# Phase 11: Stage P2 - Track P Base CLI - Context

**Gathered:** 2026-12-11, at the owner's word to start Phase 11 in a
worktree while another agent continues Phase 6.  No owner discussion was
held for the items below: each is a planning assumption taken from the
v3.0 documents, the roadmap's success criteria, and the patterns Phase 9
and Phase 6 established.  They are put to the owner at the phase's first
checkpoint, before anything lands.

**Status:** Ready for planning (assumptions mode).

## Phase Boundary

The roadmap's goal: "The everyday command line (`rc`, `bind`, `mount`,
`cat`, `echo`, `ls`) runs as Rust binaries and the Harvey versions leave
the image."  Seven requirements, CLI-01 to CLI-07
(`.planning/REQUIREMENTS.md`): `rc` (CLI-01), `bind` (CLI-02), `mount`
(CLI-03), `cat` (CLI-04), `echo` (CLI-05), `ls` (CLI-06), and each port
removed from the xtask Harvey fallback manifest in the same commit that
swaps it in, golden gate green at every such commit (CLI-07, HARN-04).

The success criteria, restated:

1. The system boots to rio with the six tools running as Rust binaries
   from the image and no Harvey copies of them present.
2. Harvey's boot and rc scripts run unmodified under the Rust `rc`, and
   the Harvey tier sweeps that exercise these tools pass.
3. The fallback manifest no longer lists the six tools, each swap is its
   own commit, and the golden gate is green at every such commit.

**In, by requirement:** the six programs, their host-testable cores and
thin r9 shells, both architectures' image manifests, the gate legs that
prove each swap, and the small `libstd_r9` platform surfaces the tools
need (below).

**Out of this phase:** the rest of the Harvey userland (`sam`, `rio`,
`upas`, the libraries) — Phase 12; kernel devices — Phase 10; any new
kernel subsystem or `port/src` change for the tools themselves; a C
compiler or APE port (out of scope by the v3.0 documents); the removal
of the named bootstrap set.

**Dependency note:** the roadmap lists Phase 9 and Phase 10 as
dependencies.  Phase 9 is complete.  Phase 10 (kernel-device parity) is
not started, but the six tools use only devices that already exist in
`port/src` (`#c`, `#d`, `#e`, `#s`, `#|`, `#p`).  This phase therefore
starts against the current devices; any Phase 10 gap a tool exposes is
recorded for Phase 10 rather than built here.

## What exists today, in one paragraph each

**The std is complete enough for userland** (Phase 9, `09-OWNER-STOP.md`).
`sys/src/libstd_r9/` is upstream `std` plus the r9 overlay: `std::fs`
over Plan 9 files, `std::process` over `fork`+`exec`, `std::env` over
`/env`, pipes, threads, sync, time, alloc, `std::os::r9`
(`bind`, `unmount`, `mount`, `rfork_self`, `post_service`, `fork`,
`wait`, `fs::OpenOptionsExt`, `fs::PermissionsExt`), and `r9-9p`.
Programs are native static ELF64, built by `cargo xtask std`, staged by
an image manifest's `source = "rust"` entry, and host-tested by
`cargo xtask test-user`.

**The userland porting template is established.**  `wc` (2026-12-06) is
the first Harvey tool replaced by Rust: a workspace under
`sys/src/libstd_r9/examples/wc/`, a pure core in `src/lib.rs` with host
unit tests, a thin `src/main.rs`, `r9-cmdlib` for Plan 9 idioms, a
manifest entry with `replaces = "amd64/bin/wc"`, an entry in
`xtask/src/testuser.rs`'s `USER_CORES`, and a swap commit whose gate
stayed green.  `docs/upstream_backport_plan.md` Initiative 3 states the
pattern.  `r9-cmdlib` already has `ArgParser` (`ARGBEGIN`/`ARGF`/
`EARGF`), `tokenize`, and `quote`/`quote_rc`.

**The image engine already enforces the swap contract.**  A manifest
entry with `source = "harvey"` is the fallback set; switching it to
`source = "rust"` with `from = "target/std/<arch>/<name>.elf"` and
`replaces = "<harvey path>"` stages the Rust artifact instead, and
`--compare-reference` reports it as `r9-replaced:`.  The Harvey file at
that path is then not staged at all.  `cargo xtask std` builds every
`rust` member in the manifest; `xtask/src/image.rs` refuses a Rust entry
that resolves into the Harvey tree (HARN-05).

**The smoke gates already exercise four of the six tools.**  On both
architectures the composed smoke gate types `echo r9shell7`, `ls /bin`
(a subset including `rc ls cat echo ps`), `cat /lib/namespace`, sends
DEL and requires rc to survive and re-prompt, and runs a fork sweep
through rc functions.  Every boot script and the interactive prompts run
on `rc` itself.  So swapping `cat`, `echo`, `ls` or `rc` is proven by
the existing smoke gate; `bind` and `mount` need new live checks.

**The Harvey sources are available read-only** under
`R9_HARVEY_DIR_AMD64`/`R9_HARVEY_DIR_ARM64` (the flake trees), and a
local checkout exists at `/Users/neilskinner/code/harvey`.  The six
tools are small except `rc`: `bind.c` 52 lines, `mount.c` 111,
`cat.c` 36, `echo.c` 40, `ls.c` 326, and `rc`'s portable core about
4,800 lines across `lex.c`, `syn.y`, `code.c`, `exec.c`, `glob.c`,
`here.c`, `io.c`, `pcmd.c`, `pfnc.c`, `simple.c`, `subr.c`, `tree.c`,
`var.c`, `trap.c`, `plan9.c`.  `rc/lib/rcmain` is the startup script the
image stages verbatim; the Rust `rc` must load and run it unchanged.
The Harvey rc sources carry a Unix build (`unix.c`) and plan9port's `rc`
is in the nix store, so a host oracle for parsing and expansion exists.

## Facts found while scouting (2026-12-11)

- `std::os::r9` has no stat(5) metadata beyond `Metadata`'s portable
  fields.  `ls -l` needs qid type/vers/path, dev, mode, atime/mtime,
  uid/gid/muid and length; a `MetadataExt` (as unix has) is the clean
  seam, over the stat(5) record `sys/fs/r9.rs` already decodes.
- `std::process::Command` supports `Stdio::File`, `Stdio::Pipe`,
  `Stdio::Parent` and pipes, but has no `exec()` that replaces the
  current process.  `rc`'s `exec` builtin and its forked children need
  one; `std::os::r9::process::CommandExt::exec` is the natural addition,
  reusing the existing child-side setup in `sys/process/r9.rs`.
- `std::os::r9::Rfork` covers `n N e E s f F` but not `m`; the kernel
  defines `RFNOMNT` and does not implement it (`port/src/rfork.rs`).
- The std already installs a note handler for its own wake note
  (`raw::notify`/`note_taken`) and answers every other note `NDFLT`.  A
  Rust `rc` needs to receive `interrupt` and other notes (the smoke
  gate's DEL check), so the note path needs a public, single-handler
  registration seam that runs the shell's trap bookkeeping and answers
  `NCONT`/`NDFLT`, while leaving the std's wake note working.
- `std::process::ExitStatus` carries a numeric code; Plan 9 statuses are
  strings and rc's `$status` is one.  A public `std::os::r9::exit(&[u8])`
  (the donor's `exits`) lets the tools and rc spell the donor's message
  exactly; `ExitCode` alone cannot.
- `std::env::vars`, `set_var`, `getcwd`/`set_current_dir` (via the
  `os.rs` floor), `Args`, `File`, `read_dir` and `IsTerminal` are in
  place for the tools.
- `mount.c`'s default path calls libauth's `fauth` + `auth_proxy`
  (`p9any`), but r9 has no `fauth` syscall: mount(2)'s auth descriptor is
  refused this era.  `mount -n` (no auth) works today; `-k` and the
  authenticated path cannot be exercised until a kernel auth device
  exists.  This is a recorded limit, not something this phase invents.
- The smoke gate's DEL check requires `rc` to survive an `interrupt`
  note; the existing `rc` does so with `notify`/`noted(NCONT)`.
- `xtask/src/testuser.rs` lists cores and host-portable shells by name;
  a new crate that is not listed fails the leg by omission, by design.

## Decisions (planning assumptions, for the owner's review)

- **D-01 — Layout follows the `wc` template.**  Each tool is a workspace
under `sys/src/libstd_r9/examples/<tool>/`: `src/lib.rs` is the pure,
host-tested core over injected readers/writers/files; `src/main.rs` is
the thin r9 shell under 50 lines of process wiring.  The cores are
listed in `USER_CORES`; only shells that build against host `std` are
listed in `USER_SHELLS`.  `bind`, `mount` and `rc` shells use
`std::os::r9` and build only for r9.  — **Reversibility:** costly — the
crate layout is the template Phase 12 inherits.

- **D-02 — Shared Plan 9 idioms go to `r9-cmdlib`.**  `ArgParser` and the
quoting/tokenizing functions stay the shared base.  New genuinely shared
pure helpers (e.g. `cleanname` path cleaning, rc list splitting) may join
it with host tests; tool-specific formatting (ls modes and times, rc
grammar) stays in the tool's core.

- **D-03 — The `libstd_r9` additions are one leading plan, shown as one
diff.**  The tools need four small platform surfaces: `fs::MetadataExt`
(stat(5) fields), `os::r9::exit(&[u8])`, `os::r9::process::CommandExt::
exec` (the donor's `exec(2)` in the current process), and a public note
registration seam (`os::r9::note::on_note`, one handler, `NCONT`/`NDFLT`,
the std's wake note still answered).  They add no `port/src` line and no
new kernel syscall; their bodies reuse the existing floors.  The plan
ships them first, with host pins, an overlay lint pass and a live check,
so every tool plan rests on a built seam.  — **Reversibility:** costly —
the public signatures become the userland ABI; changing them later
touches every tool.

- **D-04 — `rc` is a hand-written Rust AST interpreter.**  No yacc, no
ported bytecode VM.  A hand-written lexer and recursive-descent parser
cover `syn.y`'s grammar; an AST interpreter covers `exec.c`'s semantics;
word expansion, globbing, here documents and redirection follow
`lex.c`/`glob.c`/`here.c`/`io.c` rule for rule.  This is the v3.0
guide's "idiomatic Rust" and keeps the core host-testable through a
`Sys` trait (fork/exec/open/pipe/dup/wait/env/bind/mount/note).
— **Reversibility:** costly — the AST and `Sys` trait are rc's internal
contract for Phase 12's shell-adjacent tools.

- **D-05 — rc's parity scope is the donor's user-visible language and
builtins.**  Grammar: `if`/`if not`/`for`/`while`/`switch`/`fn`/`~`/
`&&`/`||`/`!`/braces/parens/subshells; words, `$var`, `$#var`, `$"var`,
subscripts, `^`, backquotes, here documents, redirections (`<`, `>`,
`>>`, `<>`, arbitrary fd forms, `>[n=m]`), pipes and `&`; `$*`, `$1`…,
`$status`, `$pid`, `$apid`, `$path` search, globbing, single-quote
quoting, comments, `-c`, `-i`, `-l`, `-s`, `-e`, `-x`, `-p`, `-m`, `-I`,
`-V`, and the builtins `cd whatis eval exec exit shift wait . finit flag
rfork`.  `$prompt`, `$home`, `$ifs`, `fn#` environment round-trip and
`/rc/lib/rcmain` loading behave as the donor's.  Known limits are
recorded, not silently changed: `rfork m` is refused because the kernel
does not implement `RFNOMNT`; `mount`'s auth path is D-08.

- **D-06 — The swap order is leaf-first, rc last.**  Each tool is its own
commit, in the order `cat`, `echo`, `ls`, `bind`, `mount`, `rc`, with
both architectures' manifests updated in that commit.  A swap commit is
only made with the aarch64 smoke gate green locally and the x86_64 smoke
or golden gate green on its venue (CI or the owner's Linux host); the
branch records which venue ran.  `rc` is last because every other gate
dialog runs on it.

- **D-07 — Gates are the existing smoke gates plus focused tool checks.**
`gates/{aarch64,x86_64}/smoke-r9.expect` already proves `echo`, `ls`,
`cat`, `rc` and DEL.  This phase extends them with the flags and error
shapes that matter (`echo -n`, `ls -l` fields, `cat` missing-file
status), adds `bind` checks (`bind -b/-a/-c`, refusal shape, `unmount`),
and adds `mount` checks against a local Rust 9P server (the `srvtest`
pattern): `mount -n`, mount/read/unmount, and a recorded auth-path
refusal.  A small `clitest` Rust program may carry the multi-step
checks so the expect scripts stay readable; it is staged like any other
`rust` member.  Host tests cover each core; the live leg covers
integration.

- **D-08 — `mount` is faithful where the kernel can be, and says where it
cannot.**  `-a -b -c -C -n -q`, `/srv/service`, `dir`, `spec`, and the
donor's error wording are implemented.  Without `-n`, the tool requests
authentication exactly as Harvey does and reports the kernel's refusal
(auth descriptors are refused this era); `-k` is accepted and passed to
that path.  This is recorded as a limit in the phase summary and in the
tool's help, not worked around with a private protocol.  — **Reversibility:**
reversible — when a kernel auth device lands, only the auth call site
changes.

  **Dated note (2026-12-11, plan review).**  r9 has no `fauth` syscall
  (`FAUTH` is a loud-unimplemented dispatch entry), so "requests
  authentication exactly as Harvey does" cannot be a call.  The tool
  reports the kernel's own auth-descriptor refusal — `mount: auth fd
  unsupported this era (D-02)` — as the recorded reason, accepts `-k`,
  and never prints, logs or uses its value.  This is a named deviation,
  mirrored in `11-06-SUMMARY.md` and `11-13-OWNER-STOP.md`, and the
  reversibility above is unchanged: only the auth call site moves when a
  kernel auth device lands.

- **D-09 — Both architectures, x86_64 first in each plan's evidence
order.**  The code is architecture-neutral Rust; the manifests, gates
and images are both.  On this host the aarch64 smoke gate is runnable
(HVF/TCG); the x86_64 venue is CI or the owner's Linux host, as Phase 6
recorded.  No plan is marked complete without its x86_64 evidence
recorded or its venue limitation named.

- **D-10 — `rc`'s host oracle is plan9port's `rc` plus Harvey's own test
material.**  The core's parser/expander tests run alongside a host
`rc` (plan9port in the nix store; Harvey's `rc/test` scripts where they
are portable), comparing tokenization, expansion, matching and status
for scripted cases.  Live execution is the guest's: `rcmain`, the boot
scripts, the smoke gate and the tier sweeps.  — **Reversibility:**
reversible — the oracle is a test harness, not a dependency.

- **D-11 — No `port/src` or kernel edits are expected, except the one the
owner approved.**  If a tool finds a kernel defect, it is recorded and, if
it blocks the phase, becomes its own red-first fix with the owner's
approval under the standing `port/src` diff-first rule.  Nothing in the
original plan set assumed such a fix.  **Amended 2026-12-12 (owner):**
the `echo` swap exposed one: `devmnt`'s client tag allocator wrapped into
the server-callback range and the 640-fork sweep wedged at 433-435 Rust
echo execs.  The owner said "Fix the kernel limiter now"; plan `11-03a`
restores the 06-03 partition (client `0x0001..=0x7FFF`, callbacks
`0x8000..=0xFFFE`, `NOTAG = 0xFFFF`), shown as
`11-KERNEL-TAG-DIFF.patch` and proven by the sweep twice.  It is the only
kernel edit this phase authorises; any further defect follows the
original rule and is put to the owner.

## Decision Index (mechanical)

| Decision | What it fixes | Plans |
|---|---|---|
| D-01 | the `wc` crate layout (pure core + thin shell) | 11-01…11-12 |
| D-02 | shared idioms in `r9-cmdlib` | 11-04, 11-07 |
| D-03 | the four `libstd_r9` seams, one leading plan and diff | 11-01 |
| D-04 | hand-written lexer/parser/AST interpreter, no yacc, no VM | 11-07…11-11 |
| D-05 | rc's user-visible language and builtin scope | 11-08…11-12 |
| D-06 | leaf-first swap order, rc last | 11-02…11-06, 11-12 |
| D-07 | smoke gates plus focused tool checks and `clitest` | 11-02…11-06, 11-12 |
| D-08 | mount's faithful surface and its recorded auth refusal (dated note) | 11-06 |
| D-09 | both architectures, x86_64 first in each plan's evidence order | every plan, 11-13 |
| D-10 | plan9port rc as the host oracle | 11-07…11-10 |
| D-11 | no `port/src` or kernel edits | every plan's prohibitions |

## Canonical References

**Downstream agents MUST read these before planning or implementing.**

### Phase scope and requirements
- `.planning/ROADMAP.md` — Phase 11 section, success criteria, and the
  phase-order table.
- `.planning/REQUIREMENTS.md` — CLI-01 to CLI-07; HARN-04/HARN-05 in
  `.planning/milestones/v3.0-REQUIREMENTS.md`; USER-05/USER-06 context
  for what stays Phase 12.
- `.planning/PROJECT.md` — golden invariant, `port/src` approval rule,
  the v3.0 document precedence, no compiler port.
- `docs/plan_r9_architecture_code_compendium_v3_0.md` and
  `docs/r9_implementation_guide_for_agentic_developers_v3_0.md` — the
  authoritative v3.0 documents, Track P and Milestone STD sections.
- `.planning/phases/09-milestone-std-libstd-r9-native-standard-library/09-CONTEXT.md`
  and `09-OWNER-STOP.md` — the std decisions this phase rests on.

### The userland pattern
- `docs/upstream_backport_plan.md` — Initiative 3, the Pure-Core /
  Thin-Shell pattern, `r9-cmdlib`, `test-user`, the 50 ms core budget.
- `sys/src/libstd_r9/README.md` — how a program is built, linked,
  staged and run.
- `sys/src/libstd_r9/examples/wc/` — the first swapped tool, the
  template for every plan here.
- `sys/src/libstd_r9/examples/cmdlib/` — `ArgParser`, `tokenize`,
  `quote`; the shared idiom crate.
- `sys/src/libstd_r9/examples/srvtest/src/main.rs` — a live 9P server,
  `mount`, `unmount`, `bind` and `post_service` in use.
- `sys/src/libstd_r9/examples/factotum/` and `domctl/` — larger pure
  cores and thin shells.

### The std seams
- `sys/src/libstd_r9/overlay/files/std/src/os/r9/mod.rs` — `bind`,
  `unmount`, `mount`, `rfork_self`, `fork`, `wait`, `MountFlags`,
  `Rfork`.
- `sys/src/libstd_r9/overlay/files/std/src/os/r9/fs.rs` — the existing
  `OpenOptionsExt`/`PermissionsExt`; `MetadataExt` joins here.
- `sys/src/libstd_r9/overlay/files/std/src/sys/fs/r9.rs` — the stat(5)
  record decoder the metadata seam exposes.
- `sys/src/libstd_r9/overlay/files/std/src/sys/process/r9.rs` — the
  child-side setup `CommandExt::exec` reuses.
- `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs` — the
  floors (`exits`, `dup`, `pipe`, `notify`/`noted`), and
  `x86_64/src/syscall.rs` / `aarch64/src/syscall.rs` for NOTIFY/NOTED.
- `port/src/rfork.rs` — the live rfork bits and `RFNOMNT`'s absence.

### Images, harness and gates
- `xtask/manifests/amd64/chain.toml` — the x86_64 fallback entries for
  `cat`, `echo`, `ls`, `rc`, and the `wc` swap precedent.
- `xtask/manifests/arm64/{bootfs,swap,suite}.toml` — the aarch64
  entries and `/rc/lib/rcmain`.
- `xtask/src/image.rs` — `source = "rust"`, `replaces`, provenance and
  `--compare-reference`.
- `xtask/src/std_build.rs` and `xtask/src/testuser.rs` — how a Rust
  example is built and host-tested; `USER_CORES`, `USER_SHELLS`.
- `nix/gates/smoke-r9.sh`, `nix/gates/smoke-r9-x64.sh`,
  `gates/aarch64/smoke-r9.expect`, `gates/x86_64/smoke-r9.expect` — the
  composed gates this phase extends.
- `flake.nix` — the gate apps (`boot-r9-smoke`, `boot-r9-smoke-x64`,
  `boot-r9-std-*`).

### The Harvey donor (read-only)
- `sys/src/cmd/rc/` — `rc.h`, `syn.y`, `lex.c`, `code.c`, `exec.c`,
  `glob.c`, `here.c`, `io.c`, `pcmd.c`, `pfnc.c`, `simple.c`,
  `subr.c`, `tree.c`, `var.c`, `trap.c`, `plan9.c`, `havefork.c`,
  `rcmain`/`rc/lib/rcmain`; `test/` for the regression scripts.
- `sys/src/cmd/{cat,echo,ls,bind,mount}.c` — the five small donors.
- `sys/src/cmd/rc/unix.c` and plan9port's `rc` — the host oracle.

## Existing Code Insights

### Reusable assets
- `wc`'s crate layout, `Files` trait, `Cargo.toml` profile and manifest
  entry are copied, not reinvented.
- `r9-cmdlib::ArgParser` covers every tool's option parsing, including
  `ARGBEGIN`'s clustered and attached-value quirks.
- `srvtest` already demonstrates a Rust 9P server, `mount`, `unmount`,
  `bind` and `post_service` in a guest; `mount`'s live leg can reuse
  its server shape.
- The smoke expect drivers already have staged-output helpers, prompt
  matching, DEL injection and a fork sweep.

### Established patterns
- Pure core over injected I/O; host tests in `src/lib.rs`; shell under
  50 lines; `< 1 s` per core (50 ms target).
- Each swap is a manifest entry change plus the same commit's gate; the
  image engine proves the Harvey file is gone (`r9-replaced:`).
- Commit messages carry no AI attribution.
- `std` overlay edits are safe bodies over the existing floors; no
  `port/src` or arch edit without the owner's word.

### Integration points
- `xtask/src/std_build.rs` builds every `rust` manifest member; new
  examples are picked up by `cargo xtask std` once listed.
- `xtask/src/testuser.rs` must list the new cores; the test-user leg
  will fail by name if one is missing.
- The smoke gates and flake apps are the live venue; the x86_64 golden
  gate is CI/Linux.

## Specific Ideas

- The Rust `rc` should run the staged `/rc/lib/rcmain` **unmodified**;
  that file is the proof of CLI-01 and stays a Harvey-staged data file.
- `rc`'s `exec` builtin and command children should use the same
  `Command` child-side setup the std already has, through
  `CommandExt::exec`, rather than a second fork/exec path with its own
  env and stdio rules.
- `mount`'s auth refusal should read as the donor would read a failed
  auth and name the kernel's limitation once, in one place.

## Deferred Ideas

- The authenticated `mount` path (`fauth`/`auth_proxy`, `-k`) — needs a
  kernel auth device; Phase 12 or a later kernel plan.
- `RFNOMNT`/`rfork m` — the kernel does not implement it; Phase 7/10 or
  a later rfork plan.
- The rest of the Harvey base utilities (grep, sed, awk, etc.) and the
  35 libraries — Phase 12.
- Job control beyond the donor's `&`/`wait`/`rfork` model (no Plan 9
  terminal job-control layer) — not a donor behavior.
- A Rust `fauth`/libauth client library — Phase 12's factotum-adjacent
  work, when the kernel has an auth fid.

---

*Phase: 11-Stage P2 - Track P Base CLI*
*Context gathered: 2026-12-11*
