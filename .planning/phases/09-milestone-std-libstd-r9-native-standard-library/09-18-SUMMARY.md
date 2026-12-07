# Plan 09-18 — Native ELF64: the image as a table of loadable segments: summary

**Status (2026-12-07).**  Built and verified on the branch
`plan-09-18-elf64` over `main` at `5f24203`: twelve commits, `770a9ac` to
`7b3ec78`, and none of it on `main`.  The kernel half is one diff for the
owner's word (`09-18-ELF64-DIFF.patch`: 19 files under `port/`,
`x86_64/` and `aarch64/`, +4,693 −829) and lands with the toolchain and
the legs that need it; STD-K06 is built and stays unticked until then.
Not pushed at the writing; landed and pushed the same day (below).  The owner's word that asked for it (2026-12-06): "I want to
reverse my decision on only supporting `a.out` binaries, as we should
execute our rust userland binaries as ELF64 natively for better metadata
and debug handling."  The decision is this phase's D-21 (`09-CONTEXT.md`);
IG-D02's lock carries its dated row (`PROJECT.md`), and the two v3.0
documents their dated notes.

**Landed (2026-12-07).** At the owner's word ("I approve the kernel
diff, make sure you push after landing it"): `main` had first been
pushed as it stood, at the same word (`origin/main` = `5f24203`; CI
on it `gates` 22 of 22 and `xtask` 10 of 10 green, `quick-gate-tcg` in
10 min 34 s (read 2026-12-07 13:21 UTC)), and was then fast-forwarded to
this branch's tip `fe96a74` — the thirteen commits (the twelve above
and the records) each keeping its hash, the diff the patch records
unchanged. The landing's pass at that tip, from a clean worktree: all
thirteen commits checked and built four ways (x86_64 in its default and
q35cpu configs, aarch64 in virtshell and virt); clippy's warning sets
the base tree's in the four configurations; the host suite 1,707 passed,
0 failed, 4 ignored; aarch64's host tests 124 and 140; both boot-tests;
the quick gate under KVM and TCG; the std gate's 259 stages under KVM
and 259 under TCG; the thirteen flake gates; and both swap gates,
aarch64's with elftest's leg last. STD-K06 ticked. Pushed with the
landing's records, as the word asked.

## What was built

- **The table (`port/src/image.rs`, `770a9ac`).**  A process image is at
  most sixteen loadable segments — `{ va, mem_len, file_off, file_len,
  exec, write }` — and the entry; what every consumer asks about a page
  is the table's word: its kind (exec, read-only data, data, the zero
  tail), what it reads (`into`, `file_off`, `len`), whether it is one
  whole page of the image (the key processes share it under), the page
  ranges a segattach and a new exec's division take as taken, and the
  private pages an RFMEM sweep and the swapped-page move walk.  A page is
  one frame: two segments may touch it, and it then takes the permission
  of the one that starts highest and holds both segments' bytes — what
  cannot be one frame is refused at exec, never mapped wrong.  The heap
  is no segment: the one range a break moves, handed to `classify` beside
  the table.  `SegKind::Rodata` is the mapping log's kind 7 on both
  architectures — read-only, not executable, file-backed, never swapped.
- **Every consumer (`08f3677` to `7ed50b1`), one group a commit.**  The
  fault path: rodata pages page in as text does, a page is filled with
  what its table says it reads, a whole read-only page of the image is
  every process's alike under the key of its page of the file, and every
  other page is the process's own under a salted key; a write to rodata
  kills as "a write to read-only data".  rfork's RFMEM sweep and the
  swapped-page move walk each writable load's pages and the heap's, in
  address order.  `validate_user_range` accepts a buffer that runs from
  one load into the next where they meet (the data-to-bss straddle the
  shape-verbatim port's pin refused, on purpose); notify and `segfree`
  read the table.  A segattach and an exec's division take the image's
  pages as taken; aarch64's eager map is every private page of the image
  with what the table says it reads.  Last, the three ranges leave
  `Segments`: `image` and `heap` stand in their place, and a.out's bss is
  the heap, as it always was.
- **The reader (`port/src/elf.rs`, `004dc84`).**  The kernel's whole
  knowledge of the format: the 64-byte header, the program header table
  (at most 64, 16 loadable), the loads they name.  No section table, no
  symbols, no relocations.  Every other program header type is skipped
  except three, refused by name.
- **The exec (`a1d5e98`).**  An exec tells an ELF64 by `\x7fELF` ahead of
  the a.out magic and loads any static ELF64 by its program headers, each
  load with exactly its flags — NX on data and rodata; the heap begins at
  the page after the whole image, as Linux places it.  Plan 9's `a.out`
  stays for Harvey's binaries: one producer of the same table, so
  Harvey's programs exercise every path.
- **The toolchain (`7c103f6`, no kernel byte).**  The link layouts
  (`sys/src/libstd_r9/ld/<arch>-r9-user.ld`) drop the 40-byte header
  placeholder: the image begins at its base on a page (`0x200000` on
  x86_64, `0x10000` on aarch64), the ELF and program headers sit before
  it on a page no load names, one load per permission each on pages of
  its own, `_end` at the bss's end.  `cargo xtask std` stops at the ELF
  (`target/std/<arch>/<program>.elf`); every example's profile says
  `debug = 0`, `strip = "none"` — its symbols, no DWARF, the owner's
  decision.  `xtask/src/elf2aout.rs` is deleted, with no consumer left;
  the 18 manifest entries take `.elf`.
- **`cargo xtask symbolize <elf> <pc>…`.**  Reads `.symtab` and its string
  table by hand and names each address with the symbol whose bytes hold
  it, as `name+0x…`, demangled through `rustc-demangle =0.1.27` — the
  version the pinned toolchain's own std pins, at the checksum its
  `library/Cargo.lock` states, no feature and no dependency.  An address
  inside no symbol is "nothing names it", never the nearest guessed at.
- **The leg (`sys/src/libstd_r9/examples/elftest`, `7f290b0`).**  A raw
  program that builds for both architectures — the overlay's floor by
  path on x86_64, stubs of its own on aarch64 — the chain image's
  sixteenth r9-built member and the swap image's fourth.  Bare, it states
  the image the kernel made of it: the data at their addresses through
  volatile loads, the bss zero, the rodata as a fold of its bytes, the
  heap from the page after `_end` (it grows, its pages are zero and take a
  write, and below that page it is refused).  Then a permission a child,
  the parent naming it by its pid and the two meeting on a rendezvous
  first: a write to the rodata, a write to the text, a call into the data
  (whose first word is a return, so that a kernel that let the data
  execute would be seen to) — the kernel kills each, the parent reaps it.
  As `elftest refuse <its own file>` it writes a patched copy into the
  ramfs `/tmp` for each of the 25 images r9 does not run, execs each
  through a child, and requires the kernel's words in the child's exit
  message; then the unpatched copy runs from the same directory.
- **The gates.**  The std gate's leg 4c3 (32 stages; the gate is 259):
  the image's lines, each fault's kernel line matched by the pid the
  program printed, the rodata writer's pc named on the host by the built
  xtask (`0x201740  elftest::write_rodata`), five refusals as stages and
  all 25 counted over the capture.  The aarch64 swap gate carries the
  same leg last, after every swap reading (34 stage lines;
  `0x1075c  elftest::write_rodata+0x4`).  Both scripts take `R9_XTASK`
  and `R9_STD_ELF`.

### Refused by name

At the header (`port/src/elf.rs`): a short header; not an ELF64; not
little-endian; a position-independent executable (`ET_DYN` — a static
PIE relieves itself in its entry point, and no program asks); not an
executable; another machine; more than 64 program headers; a program
header shorter than 56 bytes.  At the loads: `PT_INTERP`, `PT_DYNAMIC`,
`PT_TLS` (the kernel cannot set a thread pointer; the std's thread-locals
are software, D-03).

At the table (`port/src/image.rs`, in its order): no segments; more than
sixteen loadable; an empty segment; more file bytes than room; a segment
both writable and executable; an image exceeding `USTOP`; a truncated
binary; a read-only segment whose file offset and address disagree modulo
the page.  In pairs: loads that overlap; loads that share a page and
disagree on where the earlier one's bytes end in it; two read-only loads
that map one page of the image at two addresses.  Then an entry outside
an executable segment, and a private page above 16 TiB — the page cache's
key holds 32 bits of page number (`1 << 44`; read, not run).

### What it costs

Measured from one tree — `main`'s tip with step 5's patch, the chain
image assembled twice.  The fifteen x86_64 programs go from 2,869,731
bytes as `a.out` files to 4,479,400 as ELFs: the symbols are the
difference, with between one and three pages of padding in each.  The
compressed chain image goes from 1,704,393 bytes to 2,084,612 (+380,219,
22.3 %).  The ELFs linked before step 5 carried up to 11 MB of DWARF
each, which the converter threw away.  `elftest`, 93,000 bytes under one
checkout (finding 11), is the chain image's sixteenth member.

## What the execution found

Each against the plan's text or an earlier belief; none fixed silently.

1. **A page two segments touch belongs to the LATER one**, not the
   earlier one as the plan said.  A run of `mmap`s over the headers
   leaves the page with the later mapping's protection, and the image
   runs on through the addresses; the table says so, and the earlier
   segment's file bytes must run up to the later one's start.
2. **The RFMEM sweep was not whole.**  It walked one span — the data
   range's start to the bss range's end — and "the heap past the last of
   them", so with a heap below a higher load the pages they shared were
   walked as the load's and its own below it skipped.  Found by the pin
   that walks a table as an ELF states one; red first, fixed in `251a88a`.
3. **aarch64's fork could hand a child a frame under a key the child
   never computes.**  A read-only page the parent keeps its own key for —
   one that is no whole page of the image — must take the fork's copy
   arm, not the parent's frame: at eviction both re-fault, and at the
   child's exit the frame it still mapped was nobody's cached.  Found by
   reading, before any of it ran (`08f3677`).
4. **aarch64's read-only image kinds.**  A test's first run was red on
   its own expectation — it had written that user text executes at
   neither exception level; the leaf is UXN clear and PXN set, executing
   at EL0 and never at EL1.  The test was corrected; the code was not.
5. **The plan's numbers.**  Eighteen manifest entries take `.elf`, not
   seventeen; `elf2aout.rs` held nine tests, not ten.  The private key's
   bound refuses a read-only segment that begins off its page boundary
   above 16 TiB too, not only writable ones.
6. **The toolchain's first manifest edit left a stray backslash** in all
   eighteen entries, and the chain manifest failed to parse: red before
   any guest booted.  No test parsed a committed manifest;
   `image::tests::every_committed_manifest_parses` does now.
7. **lld lays an aarch64 image out as if a page were 64 KiB** and would
   keep that much of the file before the first load; `std_build` passes
   `-zmax-page-size=4096` for aarch64 (r9's page is 4 KiB on both).
8. **A report of `name + 0x4` cannot be split** where a name holds a
   ` + ` of its own (a trait object's): `name+0x4`, and the comparison
   against binutils — 6,866 of 6,866 function symbols named identically —
   counts the first form's 115 "differences" as the comparison's own.
9. **A page's permission is stated twice on each architecture** — the
   page-in's leaf and the leaf a fork maps the child's copy with
   (`fault.rs::leaf_for` and `proc.rs::SegKind::pte` on x86_64;
   `page_entry` and `SegKind::entry` on aarch64).  The first mutation of
   step 6, of the page-in's alone, left the forked child's page
   read-only and the gate green.
10. **Step 6's own, each met in a guest:** the data check comparing the
    word set to the return; `subst` turning a regex's back reference into
    byte 0x01 (the drivers' idiom is a double-quoted pattern);
    `0x1_0000_0000_0000` written for 16 TiB where it is 2^48; the wait
    message doubling a quote inside a quoted status; a patch written
  against the layout before step 5; two stages in the wrong order for
    the program's; and — on aarch64 at two CPUs — three children of three
    reaching their faults before the parent's lines naming them were out.
    The stubs that caused the last are documented since `2c3ee55`, every
    `unsafe` of the program's with its SAFETY comment or `# Safety` doc.
11. **The bytes of an r9-built program depend on the checkout's
    directory.**  Step 6's elftest is 93,000 bytes under one and 93,080
    under another, every symbol of it named with another crate
    disambiguator (`CshSlPW3uNsi5_` against `Cs25I0098QdQX_`), because
    cargo hands the crate another `-C metadata` there.  The same commit
    without `-Zbuild-std` gets the same metadata in both (`32e8e4c7fb9e70c1`,
    even with the custom target named by its path); with it, another
    (`1990a56ccac45362` against `512e5c3a079898b6`, over the overlay's
    sources; `0a371a37ac08d667` against `9be92e3665fd0f38` over the
    sysroot's).  rustc's disambiguator follows that metadata alone — one
    trivial crate compiled with the same value in two directories, with
    and without a path remap, is `Cs6uiHWc9h6hT_` each time.  What cargo
    mixes in under `-Zbuild-std` I have not read (its source is not in
    the store).  `cargo xtask symbolize` reads each file's own table and
    does not care; a reproducible image would want the metadata fixed in
    `std_build`, which is the owner's to decide.
12. **The wedge report's `argv=` carries NUL bytes to the console**, on
    both architectures: `dump_proc_states` prints the whole recorded
    argv buffer as a str (`x86_64/src/proc.rs`, `aarch64/src/proc.rs`),
    so a line with one argument ends in the terminator's byte and one
    with several holds NULs between them.  Seen in aarch64's swap-gate
    capture under a mutation: a capture that holds it is not a text file
    to every reader.  Not fixed — kernel bytes, the owner's word.

## The plan's must-haves, each to where it stands

- *The table; every consumer asks it* — `Segments` has no range but the
  heap; `classify_by_ranges`, the rule it replaced, stays under
  `cfg(test)` as the pin's oracle for nine a.out shapes.
- *Any static ELF64, each load with exactly its own permission; a.out
  stays* — elftest's three kills by name, and Harvey's binaries through
  every gate as before.
- *Refused by name* — 25 images, each by the kernel's words, in a guest
  on both architectures; the reader's and the table's own pins on the
  host.
- *Symbols, no DWARF, and a tool that reads them* — seven pins for the
  tool; the gate's `elf-fault-named` stage; no file with a DWARF section.
- *The legs* — the std gate 259 stages under KVM on `7f290b0`'s tree; the
  aarch64 swap gate with its 34 stage lines.
- *No kernel byte without the word; no `unsafe` added in production; the
  syscall list closed; riscv64 untouched* — the commits' paths; the
  audit's delta (one test-only block on x86_64; aarch64's one block
  reshaped one for one).

## Verification

Each commit, on the tree it holds, from a clean worktree:

| Step | Commit | `cargo xtask test` | aarch64 host tests | Guests under KVM |
|---|---|---|---|---|
| 1 | `770a9ac` | 1,687 / 0 / 4 | 114, 130 | quick; aarch64 boot-test, smoke |
| 2a | `08f3677` | 1,692 / 0 / 4 | 117, 133 | quick (KVM and TCG); std 227; aarch64 smoke, swap |
| 2b | `251a88a` | 1,693 / 0 / 4 | 117, 133 | quick; std 227; x86_64 swap; aarch64 smoke, swap |
| 2c | `edcdd98` | 1,697 / 0 / 4 | 118, 134 | quick; std 227; x86_64 swap; aarch64 smoke, swap |
| 2d | `eacc8c3` | 1,699 / 0 / 4 | 121, 137 | quick; std 227; x86_64 swap; aarch64 smoke, swap, boot-test |
| 2e | `7ed50b1` | 1,699 / 0 / 4 | 121, 137 | quick (KVM and TCG); std 227; aarch64 boot-test |
| 3 | `004dc84` | 1,705 / 0 / 4 | 121, 137 | quick; std 227; aarch64 smoke |
| 4 | `a1d5e98` | 1,708 / 0 / 4 | 124, 140 | quick; std 227; x86_64 swap; aarch64 smoke, swap, boot-test |
| 5 | `7c103f6` | 1,707 / 0 / 4 | 124, 140 | the same six — the first ELFs to run on r9 |
| 6 | `7f290b0` | 1,707 / 0 / 4 | 124, 140 | the same six, the std gate 259 and aarch64's swap gate with the leg |
| 6b | `2c3ee55` | none (comments only) | — | elftest's leg alone on x86_64 (37 stages); aarch64's swap gate with its leg |
| 5b | `7b3ec78` | 1,707 / 0 / 4 | — | none (two comments in xtask; no guest code) |

(`main` at `5f24203`: 1,673 passed, 0 failed, 4 ignored; aarch64 112 and
128.)  Clippy's warning sets, as multisets of (message, path), identical
to `main`'s on the four legs at every step; rustfmt: no hunk added in any
touched file, and the new files clean.  Step 6's tree was verified before
its commit as `7c103f6` plus its change — the commit holds that tree; the
commit after it, `2c3ee55`, documents elftest's stubs and changes no code
(`.entry`, `.text` and `.data` identical against step 6's build in one
checkout; 77 panic lines later, eight anonymous symbols' suffixes).  The
commit after both, `7b3ec78`, the records' sweep found and changes two
comments of xtask's that still said r9 builds `a.out`, and nothing else:
`cargo xtask check` and `cargo xtask test` on its tree from a clean
worktree, and rustfmt's verdict on xtask the same 3,013 lines of older
drift as at step 6b, no hunk added.  The kernel bytes are step 6's from
`a1d5e98` on: the diff is identical against every commit since.

Host cross-checks of step 5: all eighteen programs read through the
kernel's own reader (`port::elf::read`) under each architecture's
`USTOP`, no page carrying two loads — a temporary test in port, run and
removed, not committed; `cargo xtask symbolize` against binutils 2.46 as
the oracle: the middle of each of the 6,866 sized function symbols in
those files is named exactly as `nm -C` names the symbol.

**RED, kept in `09-18-RED.log`.**  The std gate's programs as ELF on
`main`'s kernel: `/bin/rhello: exec: bad a.out magic (not S_MAGIC amd64)`,
the gate stopped at its first program stage.  Each leg under a kernel
mutation, one boot each, the mutations never committed — the leg alone
on the unmutated kernel passing first (37 stages): the rodata mapped
writable (the writer comes back; `elf-rodata-fault`; the same on aarch64
through its swap gate), the data mapped executable (the runner comes
back; `elf-data-fault`), a `PT_TLS` header skipped by the reader (24 of
25; `elf-refuse-tls`), and the symbol source a stripped copy of the ELF
(`symbolize: the file has no symbol table`).

## Recorded limits, and what stays open

- **Not on `main`; lands at the owner's word**, as one diff — *landed
  2026-12-07, above.*  A `main` without step 4 cannot run what step 5's
  toolchain builds, so the three land together.
- **`main` is 18 commits ahead of `origin/main` (`3cca09f`), not pushed**
  — the backport plan's landings and their records; this branch makes it
  none fewer.  *Pushed 2026-12-07 at the owner's word, before the landing.*
- **aarch64's std programs wait for plan 09-14**; its raw ones build and
  run now (the swap gate's three, and `elftest`).
- **The audit's reconciliation table** (`UNSAFE-AUDIT.md`) still shows
  the counts of 2026-11-26 (191 / 156 / 32 production blocks+impls).  The
  scan this plan ran on both trees by the audit's own rule gives 259 /
  203 / 35 — on the base and on the tip alike, bar this plan's one
  test-only block.  Which of the two readings is the table's method I
  have not settled; the delta is exact and the table is not this plan's.
- **The aarch64 host tests' toolchain here** — a pinned nightly carrying
  the Linux target and a cross C toolchain, two ad-hoc store paths — had
  been garbage-collected by step 6's batch: both legs failed to build in
  one second (`can't find crate for core`), no test run.  Re-resolved at
  the same two paths, both rooted now (`target/ap-debug/a64-toolchain-root`,
  `a64-cross-root`, not tracked).  A warm target directory would have
  hidden it: the step's earlier runs show real compiles.
- **16 TiB** stays the ceiling of a writable load (the page cache's key);
  a small follow-on if a program ever needs more.
- **An image is not reproducible across checkouts** (finding 11): two
  checkouts of one commit build programs that differ in every symbol
  name and in size.  Nothing depends on it today — `symbolize` reads
  each file's own table, and the manifest's provenance check asks that a
  `rust` entry be built from this tree, not that two trees build alike.
- **Left as they are.**  The manifest tests' fixture names in
  `xtask/src/image.rs` keep `.aout` (names of files the tests write
  themselves; nothing reads the extension); the archived v3.0 roadmap
  under `.planning/milestones/` and the earlier source documents keep
  their `elf2aout` wording as history.  The two v3.0 documents the owner
  reads carry dated notes (the compendium's section 1 and section 7, the
  guide's phase table).
