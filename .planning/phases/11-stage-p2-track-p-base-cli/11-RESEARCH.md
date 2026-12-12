# Phase 11: Stage P2 — Track P Base CLI — Research

**Researched:** 2026-12-11
**Domain:** Porting Harvey's six everyday userland programs (`rc`, `bind`, `mount`, `cat`, `echo`, `ls`) to r9's Rust std (`libstd_r9`), staged by the image engine on both architectures, with the Harvey artifacts removed in the same commit as each swap.
**Confidence:** HIGH on the five small donors and the std seams; MEDIUM on `rc`'s live behaviour (the donor is fully read, but the port is a rewrite and the live gate coverage is partial); HIGH on the image/gate mechanics (read and exercised).

<user_constraints>
## User Constraints (from CONTEXT.md)

### Locked Decisions

**D-01 — Layout follows the `wc` template.**  Each tool is a workspace under `sys/src/libstd_r9/examples/<tool>/`: `src/lib.rs` is the pure, host-tested core over injected readers/writers/files; `src/main.rs` is the thin r9 shell under 50 lines of process wiring.  The cores are listed in `USER_CORES`; only shells that build against host `std` are listed in `USER_SHELLS`.  `bind`, `mount` and `rc` shells use `std::os::r9` and build only for r9.  — **Reversibility:** costly — the crate layout is the template Phase 12 inherits.

**D-02 — Shared Plan 9 idioms go to `r9-cmdlib`.**  `ArgParser` and the quoting/tokenizing functions stay the shared base.  New genuinely shared pure helpers (e.g. `cleanname` path cleaning, rc list splitting) may join it with host tests; tool-specific formatting (ls modes and times, rc grammar) stays in the tool's core.

**D-03 — The `libstd_r9` additions are one leading plan, shown as one diff.**  The tools need four small platform surfaces: `fs::MetadataExt` (stat(5) fields), `os::r9::exit(&[u8])`, `os::r9::process::CommandExt::exec` (the donor's `exec(2)` in the current process), and a public note registration seam (`os::r9::note::on_note`, one handler, `NCONT`/`NDFLT`, the std's wake note still answered).  They add no `port/src` line and no new kernel syscall; their bodies reuse the existing floors.  The plan ships them first, with host pins, an overlay lint pass and a live check, so every tool plan rests on a built seam.  — **Reversibility:** costly — the public signatures become the userland ABI; changing them later touches every tool.

**D-04 — `rc` is a hand-written Rust AST interpreter.**  No yacc, no ported bytecode VM.  A hand-written lexer and recursive-descent parser cover `syn.y`'s grammar; an AST interpreter covers `exec.c`'s semantics; word expansion, globbing, here documents and redirection follow `lex.c`/`glob.c`/`here.c`/`io.c` rule for rule.  This is the v3.0 guide's "idiomatic Rust" and keeps the core host-testable through a `Sys` trait (fork/exec/open/pipe/dup/wait/env/bind/mount/note).  — **Reversibility:** costly — the AST and `Sys` trait are rc's internal contract for Phase 12's shell-adjacent tools.

**D-05 — rc's parity scope is the donor's user-visible language and builtins.**  Grammar: `if`/`if not`/`for`/`while`/`switch`/`fn`/`~`/`&&`/`||`/`!`/braces/parens/subshells; words, `$var`, `$#var`, `$"var`, subscripts, `^`, backquotes, here documents, redirections (`<`, `>`, `>>`, `<>`, arbitrary fd forms, `>[n=m]`), pipes and `&`; `$*`, `$1`…, `$status`, `$pid`, `$apid`, `$path` search, globbing, single-quote quoting, comments, `-c`, `-i`, `-l`, `-s`, `-e`, `-x`, `-p`, `-m`, `-I`, `-V`, and the builtins `cd whatis eval exec exit shift wait . finit flag rfork`.  `$prompt`, `$home`, `$ifs`, `fn#` environment round-trip and `/rc/lib/rcmain` loading behave as the donor's.  Known limits are recorded, not silently changed: `rfork m` is refused because the kernel does not implement `RFNOMNT`; `mount`'s auth path is D-08.

**D-06 — The swap order is leaf-first, rc last.**  Each tool is its own commit, in the order `cat`, `echo`, `ls`, `bind`, `mount`, `rc`, with both architectures' manifests updated in that commit.  A swap commit is only made with the aarch64 smoke gate green locally and the x86_64 smoke or golden gate green on its venue (CI or the owner's Linux host); the branch records which venue ran.  `rc` is last because every other gate dialog runs on it.

**D-07 — Gates are the existing smoke gates plus focused tool checks.**  `gates/{aarch64,x86_64}/smoke-r9.expect` already proves `echo`, `ls`, `cat`, `rc` and DEL.  This phase extends them with the flags and error shapes that matter (`echo -n`, `ls -l` fields, `cat` missing-file status), adds `bind` checks (`bind -b/-a/-c`, refusal shape, `unmount`), and adds `mount` checks against a local Rust 9P server (the `srvtest` pattern): `mount -n`, mount/read/unmount, and a recorded auth-path refusal.  A small `clitest` Rust program may carry the multi-step checks so the expect scripts stay readable; it is staged like any other `rust` member.  Host tests cover each core; the live leg covers integration.

**D-08 — `mount` is faithful where the kernel can be, and says where it cannot.**  `-a -b -c -C -n -q`, `/srv/service`, `dir`, `spec`, and the donor's error wording are implemented.  Without `-n`, the tool requests authentication exactly as Harvey does and reports the kernel's refusal (auth descriptors are refused this era); `-k` is accepted and passed to that path.  This is recorded as a limit in the phase summary and in the tool's help, not worked around with a private protocol.  — **Reversibility:** reversible — when a kernel auth device lands, only the auth call site changes.

**D-09 — Both architectures, x86_64 first in each plan's evidence order.**  The code is architecture-neutral Rust; the manifests, gates and images are both.  On this host the aarch64 smoke gate is runnable (HVF/TCG); the x86_64 venue is CI or the owner's Linux host, as Phase 6 recorded.  No plan is marked complete without its x86_64 evidence recorded or its venue limitation named.

**D-10 — `rc`'s host oracle is plan9port's `rc` plus Harvey's own test material.**  The core's parser/expander tests run alongside a host `rc` (plan9port in the nix store; Harvey's `rc/test` scripts where they are portable), comparing tokenization, expansion, matching and status for scripted cases.  Live execution is the guest's: `rcmain`, the boot scripts, the smoke gate and the tier sweeps.  — **Reversibility:** reversible — the oracle is a test harness, not a dependency.

**D-11 — No `port/src` or kernel edits are expected.**  If a tool finds a kernel defect, it is recorded and, if it blocks the phase, becomes its own red-first fix with the owner's approval under the standing `port/src` diff-first rule.  Nothing in this phase's plan assumes such a fix.

### the agent's Discretion

CONTEXT.md records no explicit "discretion" section: it is written in assumptions mode ("No owner discussion was held for the items below: each is a planning assumption ... They are put to the owner at the phase's first checkpoint, before anything lands").  The freedom this research exercises is therefore confined to *how* each D-item is implemented (module boundaries, signatures, gate wording), never *what* is delivered.  Items where a genuine choice remains are called out in `## Open Questions`.

### Deferred Ideas (OUT OF SCOPE)

- The authenticated `mount` path (`fauth`/`auth_proxy`, `-k`) — needs a kernel auth device; Phase 12 or a later kernel plan.
- `RFNOMNT`/`rfork m` — the kernel does not implement it; Phase 7/10 or a later rfork plan.
- The rest of the Harvey base utilities (grep, sed, awk, etc.) and the 35 libraries — Phase 12.
- Job control beyond the donor's `&`/`wait`/`rfork` model (no Plan 9 terminal job-control layer) — not a donor behavior.
- A Rust `fauth`/libauth client library — Phase 12's factotum-adjacent work, when the kernel has an auth fid.
</user_constraints>

<phase_requirements>
## Phase Requirements

| ID | Description | Research Support |
|----|-------------|------------------|
| CLI-01 | `rc` runs as a Rust binary and executes Harvey's boot and rc scripts unmodified (IG-D05) | §`rc` donor survey below: complete grammar (from `syn.y`), word/expansion model (`lex.c`/`glob.c`/`here.c`), the eleven builtins (`plan9.c`), startup (`loadboot`/`/env`/`rcmain`), notes (`trap.c`/`plan9.c`), and the concrete dialect the staged `cpurc` and `rcmain` demand. The live proof is the existing aarch64 smoke gate (prompt, DEL, fork sweep) plus the x86_64 cpu leg's real `cpurc` ladder. |
| CLI-02 | `bind` runs as a Rust binary with Harvey namespace semantics | §Donor reference I: `bind.c` option set, flag-combination refusal, `-q`, and its three-way error wording; the kernel's `MMASK`/`MORDER` check and `bind: bad flags` string; `std::os::r9::{bind, unmount, MountFlags}` already exist and `srvtest` exercises them live. |
| CLI-03 | `mount` runs as a Rust binary with Harvey semantics | §Donor reference I: `mount.c`'s `-n`/fauth split, `amount0`, `catch`, option set and usage line; the kernel has **no FAUTH syscall** (`DISPATCH[10] = None`) and `sys_mount` returns `"mount: auth fd unsupported this era (D-02)"` for any `afd != -1`. D-08's "request auth exactly as Harvey does" must be a recorded refusal, not a `fauth` call. |
| CLI-04 | `cat` runs as a Rust binary | §Donor reference I: 16 KiB buffered copy loop, three `sysfatal` messages, status is the formatted message (`sysfatal` → `exits(buf)`), which is why `os::r9::exit(&[u8])` is needed. |
| CLI-05 | `echo` runs as a Rust binary | §Donor reference I: only `argv[1] == "-n"` is a flag; args joined by single blanks; trailing newline unless `-n`; `echo: write error: %r` and status `"write error"`. **`-n` requires an explicit stdout flush on r9** (see Pitfall 1). |
| CLI-06 | `ls` runs as a Rust binary | §Donor reference I: 13 flags, output order per `format()`, `dowidths`/`asciitime`/`dirmodefmt`/`fileflag`, `output()`'s per-group sort, `xcleanname`, exit `"errors"`. §The std seams 1: the stat(5) fields needed and the `FileAttr` gap that must be closed first. |
| CLI-07 | Each ported tool is removed from the xtask Harvey fallback manifest in the same commit that swaps it in, and the golden gate is green at every such commit (owner direction; HARN-04) | §Images and build: exactly which manifests stage each tool today (11 amd64 + 3 arm64 for cat/echo/ls/rc; 4 amd64 + 3 arm64 for bind; **none** for mount), how `replaces`/`r9-replaced:`/`r9-built:` prove the swap, that `suite.toml` is *generated*, and the two gates that must be green. |
</phase_requirements>

## Summary

The five small donors are small in the literal sense and large in fidelity: `cat` (36 lines), `echo` (40), `bind` (52), `mount` (111) and `ls` (326) fit the `wc` pure-core/thin-shell template almost unchanged, and their observable surface is fully enumerated below — every option letter, every width, every error string, every exit status. The one non-obvious dependency is `ls`: it needs stat(5) fields that `std::fs::Metadata` does not expose, and the std's `FileAttr` currently **discards** the record's variable part (name/uid/gid/muid) at `record()`. `MetadataExt` over `FileAttr` as it stands cannot supply `uid`/`gid`/`muid`, so the leading std plan must either keep the record's tail in `FileAttr` (recommended) or re-stat every entry (a 9P round trip per file).

`rc` is the phase. The donor's portable core is about five thousand lines and its behaviour is a web of small rules — free carets inserted by the lexer, glob marks embedded in word bytes, `$status` as a message string whose truth is "every byte is `0` or `|`", expansions that produce lists and concatenate pairwise, here documents written to `/tmp/hereXXXX.XXXX` at *compile* time, functions round-tripped through `/env/fn#name`. The authoritative grammar is `syn.y` (93 lines) and the authoritative semantics are `exec.c` + `havefork.c` + `plan9.c`; both were read in full. A host oracle exists and works: plan9port's `rc` in the nix store parses, expands, globs, pipes, and runs here docs correctly (verified this session), though its `$status` is a Unix exit code and its `finit`/`rfork`/`#d` are Unix stand-ins.

Four std seams are indeed sufficient, but their exact shapes matter: `MetadataExt` (plus the `FileAttr` tail), `os::r9::exit(&[u8])`, `os::r9::process::CommandExt::exec` returning `io::Error` like unix's, and `os::r9::note::on_note(fn(&[u8]) -> Action)`. Critically, **`rc` must not build its children with `std::process::Command`**: the std's child-side setup sweeps fds 3..32 (`sys/process/r9.rs:451`), which would destroy exactly the descriptors `rc`'s redirections and `/fd/N` names depend on, and it forks in a note group of its own (`RFNOTEG`), which would hide `rc`'s children from the console's DEL. `rc` must use `std::os::r9::fork` (`RFPROC|RFFDG|RFREND`) + `CommandExt::exec`, with `rfork_self(RFNOTEG)` in async children, matching Harvey's `Xasync`/`Xpipe`/`execforkexec`.

**Primary recommendation:** ship one leading std plan (D-03) that adds the four surfaces *and* extends `FileAttr` to keep the stat(5) variable part; then five leaf plans in D-06's order with manifest edits + regenerated `suite.toml` + gate extensions per commit; then `rc` as a multi-step plan (lexer → parser → expansion/glob → interpreter/builtins → shell + oracle pins), always with the aarch64 smoke gate green locally and the x86_64 gate green on CI (TCG) or the owner's Linux host.

## Architectural Responsibility Map

| Capability | Primary Tier | Secondary Tier | Rationale |
|------------|-------------|----------------|-----------|
| `cat`/`echo`/`ls` argument parsing, formatting, byte copying | Userland process (pure core, host-testable) | — | No kernel state; pure functions over injected readers/writers and `Metadata`. |
| stat(5) field exposure (`dev`, qid, mode, times, length, uid/gid/muid) | `std` overlay (`sys/fs/r9.rs` + `os/r9/fs.rs`) | Kernel (`stat`/`fstat` already return the record) | The kernel already emits the record; only the std decode is missing. |
| Name-space mutation (`bind`, `unmount`, `mount`) | Kernel (`BIND`/`UNMOUNT`/`MOUNT` syscalls) | Userland tool (option/flag mapping and error wording) | The kernel owns the mount table and refuses auth descriptors; tools never emulate. |
| Process creation / exec / wait | Kernel (`RFORK`, `EXEC`, `AWAIT`) | `std::os::r9` floors | r9 has no `posix_spawn`; fork+exec is the only shape, and `await` is any-child. |
| Signal/note handling (DEL, trap functions) | Kernel (`NOTIFY`/`NOTED` delivery) | `os::r9::note` seam + `rc`'s trap table | The kernel builds the handler frame; rc only records and answers NCONT. |
| Environment (`/env`, `fn#`, list variables) | Kernel device (`#e` via `devenv`) | `rc` (raw reader/writer; **not** `std::env`, which NUL→space-converts) | List values are NUL-separated on disk; `std::env` deliberately flattens them. |
| Command lookup (`$path`) and globbing | Userland (`rc` core) | Kernel (`stat`/directory reads) | Plan 9 has no `execvp`; `rc` walks `$path` and globs itself. |
| Image membership / fallback removal | `xtask` image engine + manifests | Reference bake member lists | `--compare-reference` is the proof; the engine refuses drifts. |

## Standard Stack

### Core

| Library / Tool | Version | Purpose | Why Standard |
|---------|---------|---------|--------------|
| `libstd_r9` (`sys/src/libstd_r9`) | in-tree, Rust nightly 1.95.0 (2026-01-29) | The r9 `std` overlay every program builds against | Phase 9's deliverable; the only std that targets `x86_64-unknown-r9`/`aarch64-unknown-r9`. |
| `r9-cmdlib` (`sys/src/libstd_r9/examples/cmdlib`) | in-tree (`0.1.0`) | `ArgParser` (`ARGBEGIN`/`ARGF`/`EARGF`), `tokenize`, `quote`, `quote_rc` | D-02's shared idiom crate; `wc` already depends on it. |
| `r9-9p` (`examples/r9-9p`) | in-tree | A Rust 9P server for the `mount` live leg (`srvtest` pattern) | Already used by `srvtest` and `factotum`; D-07 names the pattern. |
| `cargo xtask` (`xtask/`) | in-tree | `std`, `image`, `test`, `test-user`, `std-upstream-manifest`, `symbolize`, `gate` | The only build/stage/gate driver; no Makefile path for r9-built members. |
| plan9port `rc` | nix store `plan9port-0-unstable-2025-11-10` | Host oracle for parsing/expansion (D-10) | Verified working this session; `$status` is a Unix code and `finit`/`rfork` are Unix stand-ins. |
| QEMU | 11.1.2 (devshell) | aarch64 HVF/TCG; x86_64 TCG/KVM | `boot-r9-smoke` / `boot-r9-smoke-x64`. |
| expect + dtc | `/usr/bin/expect`, dtc 1.8.1 | Gate drivers and DTB patching | The gate scripts spawn them directly. |

### Supporting

| Library / Tool | Version | Purpose | When to Use |
|---------|---------|---------|-------------|
| `std::fs`, `std::io`, `std::process` (portable parts) | rustc 1.95 nightly | File I/O, buffered readers/writers, `process::id` | In every core and shell; `Command` only where the fd sweep is harmless (e.g. `clitest`). |
| `std::os::r9::{bind, unmount, mount, MountFlags, Rfork, rfork_self, fork, wait, WaitMsg, post_service}` | Phase 9 (`os/r9/mod.rs`) | Name space, fork/wait, service posting | `bind`, `mount`, `rc` shells; `clitest`. |
| `std::os::r9::fs::{OpenOptionsExt, PermissionsExt}` | Phase 9 (`os/r9/fs.rs`) | `mode`, `close_on_exec`, `remove_on_close`, mode word | Here-doc temp files, `/env` writes, `rc`'s `>[n=m]` (via plain fds), `ls`. |

### Alternatives Considered

| Instead of | Could Use | Tradeoff |
|------------|-----------|----------|
| `std::process::Command` for rc's children | `std::os::r9::fork` + `CommandExt::exec` | `Command` closes fds 3..32 and forks with `RFNOTEG`; both break rc (see Pitfall 2). |
| A ported bytecode VM (the donor's `code.c`) | Hand-written AST interpreter (D-04, locked) | The VM's opcode set is an implementation detail; the AST keeps the core testable. |
| `std::env::{vars,var_os}` for rc's environment | `fs::read_dir("/env")` + `File::read` raw | `std::env` turns NUL separators into spaces (`sys/env/r9.rs:101-108`), destroying list values. |
| Re-statting each `ls` entry for owners | Keep the stat(5) tail in `FileAttr` | One extra 9P round trip per file vs. one small allocation per entry. |
| `yacc` | `syn.y` read as the spec, recursive descent in Rust | Locked by D-04; `syn.y`'s 93 lines are the complete grammar. |

**Installation:** none — this phase adds no external package; every crate is a path inside the repo and every tool is a `[workspace]` of its own (D-01).

**Version verification:** the toolchain and gate tools were probed in the devshell this session (`cargo 1.95.0-nightly (efcd9f586 2026-01-23)`, `rustc 1.95.0-nightly (842bd5be2 2026-01-29)`, QEMU 11.1.2, dtc 1.8.1); no registry lookup applies.

## Package Legitimacy Audit

This phase installs no external package. Every dependency is an in-repo path crate (`r9-cmdlib`, `r9-9p`) or the toolchain's own `std` built by `-Zbuild-std`. The Package Legitimacy Gate is therefore **not applicable** and no audit table is produced; a plan task that introduces a registry dependency would violate D-01/D-02 and the `TESTING.md` no-registry rule.

## Environment Availability

Probed on the research host (macOS 15, Apple M5 Max, arm64) and inside `nix develop`:

| Dependency | Required By | Available | Version | Fallback |
|------------|------------|-----------|---------|----------|
| `cargo` / `rustc` | every build, `xtask` | ✓ (devshell) | 1.95.0-nightly (2026-01-23/29) | — |
| `qemu-system-aarch64` | `boot-r9-smoke`, std/suite a64 | ✓ (devshell) | 11.1.2 | — |
| `qemu-system-x86_64` | `boot-r9-smoke-x64` | ✓ (devshell) | 11.1.2 | CI `ubuntu-latest` TCG; owner's Linux host KVM |
| HVF (aarch64 accel) | local aarch64 gate | ✓ (darwin arm64) | — | `R9_ACCEL=tcg` |
| KVM | x86_64 gate default accel | ✗ on macOS | — | `R9_ACCEL=tcg` (CTreat, slower) or CI |
| `expect` | gate drivers | ✓ | system 5.45 | — |
| `dtc`/`fdtput` | DTB patch for aarch64 | ✓ (devshell) | 1.8.1 | — |
| `mkpaqfs` | image bake | only via `R9_MKPAQFS` (flake) / `nix run` | — | `nix run .#boot-r9-smoke` supplies it |
| `plan9port` `rc` | host oracle (tests only) | ✓ (nix store) | 0-unstable-2025-11-10 | Harvey `.out` binaries if needed |
| Harvey trees (read-only) | staging/oracle | ✓ via `R9_HARVEY_DIR_*` (devshell) | — | local checkout `/Users/neilskinner/code/harvey` |
| `R9_HARVEY_REFERENCE_{AMD64,ARM64}` | `--compare-reference` | ✓ exported by devshell (lazy) | — | named error when unset (never skipped) |

**Missing dependencies with no fallback:**
- None for the aarch64 leg on this host.
- The x86_64 leg's default accelerator (KVM) is absent on macOS; `R9_ACCEL=tcg` is the explicit, no-silent-downgrade fallback, and CI is the authoritative venue.

**Missing dependencies with fallback:**
- `mkpaqfs` outside the flake: run `nix run .#boot-r9-smoke` / `.#boot-r9-smoke-x64` rather than the shell script directly.
- A writable `/tmp` in the guest for here documents: the std/suite/swap gates already mount `ramfs` on `/tmp`; the plain smoke gates do not (Pitfall 8).

## The std seams (D-03) — verified design and anchors

D-03's four surfaces are sufficient **for the tools**, with one correction and one addition that the plan must decide: `MetadataExt` cannot deliver `uid`/`gid`/`muid` from the current `FileAttr`, and `mount`'s `aname: &str` cannot carry a non-UTF-8 `spec`.

### 1. `std::os::r9::fs::MetadataExt` — and the `FileAttr` gap

**What `ls` needs** (from `ls.c`'s `format`/`dowidths`/`compar`/`fileflag`):

| Field | Used by | stat(5) offset (little-endian) |
|-------|---------|-------------------------------|
| `type` (u16, "for kernel use") | `-l`'s `%C` field | 2 |
| `dev` (u32) | `-l` field and `-l` width | 4 |
| `qid.type` (u8), `qid.vers` (u32), `qid.path` (u64) | `-q`, `-F` (QTDIR), sort | 8, 9, 13 |
| `mode` (u32) | `%M`, `-T` (DMTMP), `-F` (0111), `-l` width | 21 |
| `atime`/`mtime` (u32 secs) | `-l`/`-u`, `-t`/`-u` sort, `asciitime` | 25, 29 |
| `length` (u64) | `-l`, `-s` | 33 |
| `uid`, `gid`, `muid` (byte strings, length-prefixed) | `-l` (uid/gid), `-m` (muid) | after the name at 41 |

Evidence: `[VERIFIED: sys/src/libstd_r9/overlay/files/std/src/sys/fs/r9.rs:55-65 — "const FIXED: usize = 41;" with "const MODE: usize = 21; const ATIME: usize = 25; const MTIME: usize = 29; const LENGTH: usize = 33;"]` and `[VERIFIED: /Users/neilskinner/code/harvey/sys/src/cmd/ls.c:229-237 — "%M %C %*ud %*q %*q %*llud %s "]`.

**The gap.** `FileAttr` keeps only the 41 fixed bytes:

- `[VERIFIED: …/sys/fs/r9.rs:166-174 — "#[derive(Clone, Copy, PartialEq, Eq)] pub struct FileAttr { stat: [u8; FIXED], }" and "fn of(b: &[u8]) -> io::Result<FileAttr> { Ok(FileAttr { stat: *record(b)?.0 }) }"]`
- `record()` returns `(&fixed, &name, whole)` and its doc says so: `[VERIFIED: …/sys/fs/r9.rs:146-162 — "fn record(b: &[u8]) -> io::Result<(&[u8; FIXED], &[u8], usize)>"]`.
- `DirEntry::metadata()` promises "the entry's record, read with the directory: no second call" — `[VERIFIED: …/sys/fs/r9.rs:396-399 — "pub fn metadata(&self) -> io::Result<FileAttr> { Ok(self.stat) }"]` — but it cannot give owners.

So the plan must choose, and the recommendation is **(A)**:

**(A) Extend `FileAttr` to keep the variable part.** Store the owner strings (three `OsString`s, or one `Box<[u8]>` tail plus lengths) in `FileAttr`, drop `Copy` (keep `Clone`), and add `MetadataExt` accessors in `os/r9/fs.rs` over `crate::fs::Metadata::as_inner()`. This honours the "no second call" promise, costs 3 small allocations per directory entry (or one `Box<[u8]>`), and is the only option that makes `Metadata` self-sufficient for non-directory arguments (`ls no-such-dir/../file` uses `dirstat`, not `read_dir`). `[ASSUMED]` that this shape is acceptable inside D-03's "four surfaces" (A1).
**(B) Re-stat per entry.** `ls -l` costs one extra Tstat round trip per entry through a 9P mount; simple, but it contradicts the read_dir design note and makes `ls -l /bin` visibly slower over devmnt.
**(C) A separate `DirEntryExt` only.** Cannot serve `fs::metadata(path)` for the non-directory arguments `ls` must print with `-l`.

**Recommended signature** (mirrors `std::os::unix::fs::MetadataExt` where a unix analogue exists; `qid` is r9's analogue of `ino` and is a struct because `-q` prints all three components):

```rust
// sys/src/libstd_r9/overlay/files/std/src/os/r9/fs.rs
pub struct Qid { pub path: u64, pub vers: u32, pub typ: u8 }

pub trait MetadataExt {
    fn dev(&self) -> u32;        // unix: dev() -> u64
    fn qid(&self) -> Qid;        // unix: ino() -> u64; r9 needs vers and type too
    fn mode(&self) -> u32;       // unix: mode() -> u32 (same word, Plan 9 flags above 0777)
    fn length(&self) -> u64;     // unix: size() -> u64
    fn atime(&self) -> u32;      // seconds; stat(5) has no nanoseconds
    fn mtime(&self) -> u32;
    fn type_(&self) -> u16;      // the stat(5) "for kernel use" word; `ls -l`'s %C
    fn uid(&self) -> &OsStr;     // Plan 9 owners are strings, not ids
    fn gid(&self) -> &OsStr;
    fn muid(&self) -> &OsStr;    // "" when the server sent none
}
impl MetadataExt for crate::fs::Metadata { /* self.as_inner() */ }
```

Anchor for the impl: `[VERIFIED: (toolchain rust-src 1.95.0) library/std/src/fs.rs:200 — "pub struct Metadata(fs_imp::FileAttr);"]` and `:2198-2202 — "impl AsInner<fs_imp::FileAttr> for Metadata { fn as_inner(&self) -> &fs_imp::FileAttr { &self.0 } }"`. The trait belongs in `os/r9/fs.rs`, which already imports `AsInner` and is `#![forbid(unsafe_code)]` (`[VERIFIED: …/os/r9/fs.rs:15-20, 56-72]`).

Constants the tool needs and the overlay lacks: `DMAUTH = 0x08000000` and `DMTMP = 0x04000000` (the `ls -T` bit). Evidence `[VERIFIED: /Users/neilskinner/code/harvey/sys/include/libc.h:600-605 — "#define DMDIR 0x80000000 ... #define DMTMP 0x04000000"]`; `r9-9p` already defines `DMTMP` (`[VERIFIED: sys/src/libstd_r9/examples/r9-9p/src/stat.rs:27 — "pub const DMTMP: u32 = 0x0400_0000;"]`), but `ls` must not depend on the 9P crate for one bit. Put the four mode bits in `r9-cmdlib` (D-02 allows shared pure helpers) or define them privately in `ls`'s core with a pin.

**Faithful detail:** r9's own servers write `type = 0` and `muid = uid` (`[VERIFIED: port/src/devroot.rs:283-296 — "w.u16(0); // type: unused this era" and "w.string(&dir.uid); // muid"]`), and `devmnt` passes the server's bytes through unchanged. The donor prints the type word with `%C` (a rune), so `ls -l` on a devroot-backed file emits a literal NUL byte in the type field. Reproduce the donor's `%C` if fidelity is the goal, but **do not** write a gate regex that spans that field. `[ASSUMED]` that this is acceptable (A7).

### 2. `std::os::r9::exit(&[u8]) -> !`

`raw::exits` already exists and is exactly the kernel call:

- `[VERIFIED: …/sys/pal/r9/raw.rs:483-486 — "pub fn exits(msg: &[u8]) -> ! { let mut buf = [0u8; ERRMAX]; let n = msg.len().min(ERRMAX - 1); ... }"]`
- `os::exit(code)` shows the shape to mirror, including the family/descriptor cleanup: `[VERIFIED: …/sys/pal/r9/os.rs:89-113 — "pub fn exit(code: i32) -> ! { if end() { release(); } ... raw::exits(&buf[i..]) }"]`.

**Recommended signature and body:**

```rust
// os/r9/mod.rs (safe body; calls the crate-internal floor)
pub fn exit(message: &[u8]) -> ! {
    crate::sys::pal::r9::os::exit_with_message(message)
}
```
with `exit_with_message` in `sys/pal/r9/os.rs` doing `if end() { release(); } raw::exits(message)` — i.e. exactly `exit`'s first half, then the donor's message (no decimal conversion). A tool that has already flushed its streams calls it; the seam must **not** flush std's buffers (it cannot: `cleanup()` is empty and stderr/stdout are line-buffered — Pitfall 1).

Use sites: `cat`'s `sysfatal`, `echo`'s `"write error"`, `ls`'s `"errors"`/`"usage"`, `bind`'s `"bind"`/`"usage"`, `mount`'s `"mount"`/`"open"`/`"usage"`/`exits(m)`, and `rc`'s `Exit(stat)` (`[VERIFIED: /Users/neilskinner/code/harvey/sys/src/cmd/rc/plan9.c:604-610 — "void Exit(char *stat) { Updenv(); setstatus(stat); exits(truestatus()?\"\":getstatus()); }"]`).

### 3. `std::os::r9::process::CommandExt::exec`

Unix's shape is the model to copy exactly: `[CITED: (toolchain rust-src 1.95.0) library/std/src/os/unix/process.rs:165 — "fn exec(&mut self) -> io::Error;"]`, with the default body `self.as_inner_mut().exec(sys::process::Stdio::Inherit)` (`:249-253`). Mirror it:

```rust
// os/r9/process.rs — a NEW file under the os/r9 signature directory
pub trait CommandExt {
    /// Replaces the current process with the command. Returns only on failure.
    fn exec(&mut self) -> io::Error;
}
impl CommandExt for crate::process::Command {
    fn exec(&mut self) -> io::Error { self.as_inner_mut().exec() }
}
```
`sys::process::r9::Command::exec(&mut self) -> io::Error` should:

1. `let side = self.child_side()?;` — this validates program/args (`Exec::new`) and computes cwd/env changes (`[VERIFIED: …/sys/process/r9.rs:315-353]`). It allocates **before** any fork, as unix's does.
2. Dup the three streams **if and only if** the caller set them, then **not** sweep fds 3..32.
3. Apply `cwd` (chdir) and the env removes/sets if any.
4. `if side.image.exec() { unreachable!() } else { io::Error::last_os_error() }` — `Exec::exec` is `[VERIFIED: …/sys/pal/r9/rt.rs:515-517 — "pub(crate) fn exec(&self) -> bool { ... raw::exec(...) == 0 }"]`.

**Why not reuse `in_child()`.** It does four things rc must not have:

- `[VERIFIED: …/sys/process/r9.rs:440-455 — "fn in_child(&self) -> ! { ... for fd in 3..MAX_FDS { if fd != self.status { let _ = raw::close(fd); } }"]` — this would close every descriptor `rc`'s `doredir` had just installed at fd ≥ 3, every `|[n]`/`>[n=m]` target, and every `/fd/N` name handed to a child.
- It reports failure through a status pipe owned by a waiter thread — meaningless in `rc`'s own process.
- It is `-> !`; `exec` must return the kernel's reason so `rc` can print `cmd: <errstr>` and exit `"can't exec: <errstr>"`.
- It writes the environment from `Command::env`; `rc` has already called `Updenv()` and wants the `/env` group as it stands.

**Descriptor/arena assumptions:** none break in the recommended shape. `Command::new` + `exec` with no `env`/`cwd`/stdio set does nothing but build `Exec` and call `EXEC`; `rc` performs `doredir` first with `dup`/`close`. `dup` keeps the `cexec` bit (`[VERIFIED: port/src/dat.rs:308, 338 — "cexec: self.cexec," in both clone paths]`), so a dup'd redirection survives the kernel's exec sweep — but `rc` opens its redirection files without `OCEXEC`, so nothing is swept anyway.

### 4. `std::os::r9::note::on_note`

The std's note machinery is a single kernel handler (`raw::notify()`) plus a Rust half that answers the wake note `NCONT` and everything else `NDFLT`:

- `[VERIFIED: …/raw.rs:709-713 — "pub fn notify() -> bool { unsafe { sys1(nr::NOTIFY, note_handler as *const () as usize) == 0 } }"]`
- `[VERIFIED: …/raw.rs:779-791 — "extern \"C\" fn note_taken(note: *const u8) -> ! { ... let ours = &bytes[..end] == WAKE_NOTE; if noted(if ours { NCONT } else { NDFLT }) != 0 { exits(b\"r9std: note handler: noted refused\"); } ... }"]`
- `[VERIFIED: …/raw.rs:183-185 — "pub const WAKE_NOTE: &[u8] = b\"r9std: wake\";"]`

The kernel delivers at the return-to-ring-3 boundary, sets `notified`, and `noted(NCONT)` resumes the interrupted code; `NOTED` validates the resume frame (`[VERIFIED: x86_64/src/syscall.rs:2523-2602 — deliver_notes's "handler's Ureg* arg0 rides ureg->bp ... frame.pc = handler" ... "NOTED's decision for NCONT/NRSTR/NSAVE"]`). A second note stays queued while a handler runs (`:2540-2544`).

**Recommended API** (single handler, install-only, wake note preserved):

```rust
// os/r9/note.rs — safe; delegates to the raw floor
pub enum Action { Continue, Default }   // NCONT / NDFLT

/// Installs the process's one note handler.  The std's own wake note is
/// answered NCONT before `handler` is consulted.  Install-only: a handler is
/// never taken back (a wake note still on its way must find one).
pub fn on_note(handler: fn(note: &[u8]) -> Action) -> io::Result<()>;
```

In `raw.rs`, add a `static USER_NOTE: AtomicUsize` (a `fn` pointer, not a closure: no captures, no allocation) and change `note_taken` to:

```rust
let ours = &bytes[..end] == WAKE_NOTE;
let action = if ours { NCONT } else {
    let h = USER_NOTE.load(Ordering::Acquire);
    if h == 0 { NDFLT } else {
        let f: fn(&[u8]) -> Action = transmute(h);  // SAFETY: only on_note stores
        match f(&bytes[..end]) { Action::Continue => NCONT, Action::Default => NDFLT }
    }
};
if noted(action) != 0 { exits(b"r9std: note handler: noted refused"); }
```

and `on_note` stores the pointer **then** calls `raw::notify()`, so a process that never parks a futex still has the handler installed (today `notify()` is only called from `futex.rs:184` on the first timed park).

**Rules the plan must state for handler authors:** the handler runs on the interrupted thread's stack with the note already popped; it must not take a `std` lock or allocate if the interrupted code could hold that lock (rc's handler only does atomic stores — `interrupted`, `trap[i] += 1`, `ntrap += 1` — exactly Harvey's `notifyf`); it must not call `noted` itself; `Action::Default` ends the process with the note as its exit message.

**`mount`'s `catch`:** `[VERIFIED: /Users/neilskinner/code/harvey/sys/src/cmd/mount.c:98-104 — "void catch(void *x, char *m) { ... fprint(2, \"mount: %s\\n\", m); exits(m); }"]`. With `Action::Default` the process ends with the note message but loses the `mount: ` prefix; to keep the donor's line, mount's handler writes `mount: <note>\n` to fd 2 with `raw::pwrite` (no allocation, one syscall) then returns `Action::Default`. Record whichever is chosen.

### 5. (Decision needed) `mount`'s `aname` and byte strings

`std::os::r9::mount` takes `aname: &str` (`[VERIFIED: …/os/r9/mod.rs:289-307 — "pub fn mount(fd: BorrowedFd<'_>, afd: Option<BorrowedFd<'_>>, old: &Path, flags: MountFlags, aname: &str) -> io::Result<()>"]`). `rc`'s words are bytes. Change the parameter to `aname: impl AsRef<[u8]>` (accepts `&str` at every existing call site — `srvtest` passes literals) or add a `mount_bytes` twin. This is a small, source-compatible-of-call-sites change and should ride the same leading plan.

## Donor reference I — the five small tools

All citations are to the read-only Harvey checkout at `/Users/neilskinner/code/harvey` (the flake trees carry the same sources; the local checkout was read). Line numbers are absolute.

### `cat` — 36 lines (`sys/src/cmd/cat.c`)

- **Options:** none. `argv0 = "cat"`.
- **Behaviour:** with no operands, `cat(0, "<stdin>")`; otherwise each operand is opened `OREAD`, copied, and closed. The copy loop is `char buf[16*1024]` with `read` → `write(1, buf, n)` and a short-write check. `[VERIFIED: /Users/neilskinner/code/harvey/sys/src/cmd/cat.c:5-15 — "char buf[16*1024]; ... while((n=read(f, buf, (long)sizeof buf))>0) if(write(1, buf, n)!=n) sysfatal(\"write error copying %s: %r\", s); if(n < 0) sysfatal(\"error reading %s: %r\", s);"]`
- **Error wording and status (exact):**
  - open failure → `sysfatal("can't open %s: %r", argv[i])`; printed by `sysfatal` as `cat: can't open <name>: <errstr>` on fd 2, and `exits(buf)` makes the **status the formatted message** `[VERIFIED: /Users/neilskinner/code/harvey/sys/src/libc/9sys/sysfatal.c:9-16 — "vseprint(buf, ...); if(argv0) fprint(2, \"%s: %s\\n\", argv0, buf); ... exits(buf);"]`
  - read failure → `error reading <name>: <errstr>`
  - short write → `write error copying <name>: <errstr>`
- **Normal exit:** `exits(0)` (empty message).
- **Notes for the port:** the donor writes each read's bytes with one `write`; a Rust port using `io::copy` into `stdout()` is observably identical except for buffering (stdout is line-buffered, not block-buffered). Use `write_all` and `flush`; on a write error the status must be the donor's message, so `os::r9::exit(&[u8])` is required. `-` is **not** a `cat` operand on Plan 9 (it is a file name); do not add GNU semantics.
- **Man page:** `[VERIFIED: /Users/neilskinner/code/harvey/sys/man/1/cat:19-42 — "Cat reads each file in sequence ... If no file is given, cat reads from the standard input. Output is buffered in blocks matching the input."]`

### `echo` — 40 lines (`sys/src/cmd/echo.c`)

- **Options:** a single one, recognised only as `argv[1]`: `if(argc > 1 && strcmp(argv[1], "-n") == 0) nflag = 1;` `[VERIFIED: …/echo.c:11-13]`. Therefore `echo -n -n` prints `-n\n`, `echo -n` prints nothing, and `echo --` prints `--`.
- **Output:** operands joined by one space, newline unless `-n`, one `write(1, buf, p-buf)`. `[VERIFIED: …/echo.c:24-32 — "if(i < argc-1) *p++ = ' '; ... if(!nflag) *p++ = '\\n';"]`
- **Error:** `fprint(2, "echo: write error: %r\n")` then `exits("write error")` `[VERIFIED: …/echo.c:34-37]`.
- **Normal exit:** `exits((char*)0)`.
- **Man page diagnostics:** "the exit status is `write error`" `[VERIFIED: /Users/neilskinner/code/harvey/sys/man/1/echo:21-25]`.
- **Critical r9 detail:** `echo -n` writes no newline, and r9's `Stdout` is a `LineWriter` whose flush is the only thing that pushes a partial line; `std::sys::pal::r9::cleanup` is empty (`[VERIFIED: …/sys/pal/r9/mod.rs:58-61 — "pub unsafe fn cleanup() {}"]`). The shell must call `flush()` before returning/exiting or the output is lost. See Pitfall 1.

### `ls` — 326 lines (`sys/src/cmd/ls.c`)

**Options (13):** `F d l m n p q Q r s t T u`. Usage string exactly `usage: ls [-dlmnpqrstuFQT] [file ...]` `[VERIFIED: …/ls.c:70]`, status `"usage"`.

| Flag | Effect (verbatim behaviour) |
|------|------------------------------|
| `-F` | append `/` after directories and `*` after files with `0111 & db->mode` (`fileflag`, `[VERIFIED: …/ls.c:196-206]`) |
| `-d` | a directory argument is listed itself, not its contents (`[VERIFIED: …/ls.c:102 — "if((db->qid.type&QTDIR) && dflag==0)"]`) |
| `-l` | long format: `%M %C %*ud %*q %*q %*llud %s ` then name (`[VERIFIED: …/ls.c:229-237]`) |
| `-m` | `[muid] ` before the name, padded to `mwidth` (`[VERIFIED: …/ls.c:216-220]`) |
| `-n` | do not sort (`if(!nflag) qsort(...)`, `[VERIFIED: …/ls.c:142-143]`) |
| `-p` | print only the final path element (ignore the prefix) (`[VERIFIED: …/ls.c:147 — "if(!pflag && (s = dirbuf[i].prefix))"]`) |
| `-q` | `(%.16llux %*lud %.2ux) ` — qid path in hex, vers decimal, type 2-hex (`[VERIFIED: …/ls.c:221-225]`) |
| `-Q` | do **not** quote names (`"%s%s\n"` instead of `"%q%s\n"`, `[VERIFIED: …/ls.c:237]`) |
| `-r` | reverse the comparison (`[VERIFIED: …/ls.c:285-286]`) |
| `-s` | `%*llud ` of `(length+1023)/1024` first (`[VERIFIED: …/ls.c:213-215]`) |
| `-t` | sort by mtime (atime if `-u`) latest first (`[VERIFIED: …/ls.c:262-266]`) |
| `-T` | `t ` if `mode&DMTMP` else `- ` (`[VERIFIED: …/ls.c:226-227]`) |
| `-u` | with `-t` sort by atime; with `-l` print atime instead of mtime (`[VERIFIED: …/ls.c:236, 263-265]`) |

**Output pipeline (order matters):**
1. `Binit(&bin, 1, OWRITE)`; `doquote = needsrcquote; quotefmtinstall(); fmtinstall('M', dirmodefmt);` `[VERIFIED: …/ls.c:55, 74-76]`.
2. `output()` sorts (unless `-n`) the accumulated entries of one group, calls `dowidths` over them, then prints each. `[VERIFIED: …/ls.c:135-157]`
3. For a directory argument: `output()` (flush previous group) → `open` + `dirreadall` → entries get `prefix = multi ? s : 0` → `output()`. For a file argument: the entry's `prefix` is the dirname when the cleaned name contains `/` and `-p` is off. `[VERIFIED: …/ls.c:102-131]`
4. With no arguments: `errs = ls(".", 0)` — bare names, no prefix.

**`ls -l` field construction:**
- mode: `dirmodefmt` — first char `d`/`a`/`A`/`-`; second `l`/`-`; then three `rwx` triplets from bits 6/3/0. `[VERIFIED: /Users/neilskinner/code/harvey/sys/src/libc/9sys/dirmodefmt.c:31-46]`
- type: `%C` of `db->type` (a rune; see the MetadataExt note about NUL on r9's devroot).
- dev: `%ud`; uid: `%q` left-justified to `-uwidth`; gid: `%q` to `-gwidth`; length: `%llud` to `lwidth`.
- time: `asciitime(now? mtime : atime)` — `ctime(l)+4`, either 12 chars `Mmm dd hh:mm` when within 6 months past / 1 day future, or 7 chars `Mmm dd` + 5 chars ` yyyy`. `[VERIFIED: …/ls.c:290-305]`
- width computation: `dowidths` measures `-s`, `-q`, `-m`, `-l` (dev, uid, gid, length) per group. `[VERIFIED: …/ls.c:159-194]`
- quoting: `%q` with `doquote = needsrcquote`; the quote set is `[<= ' ', "`^#*[]=|\\?${}()'<>&;"]` `[VERIFIED: /Users/neilskinner/code/harvey/sys/src/libc/port/needsrcquote.c:5-11]`.

**Sort:** `compar` compares prefix then name with `strcmp`; on equality it uses the **pointer value** (`(a<b? -1 : 1)`) — deterministic per run, not a stable sort of equal names; `-r` negates. `[VERIFIED: …/ls.c:253-288]`

**Cleaning:** `xcleanname` compresses `//` and strips a trailing `/` (but does not resolve `.`/`..`); it is applied to the argument before it is used as a prefix. `[VERIFIED: …/ls.c:307-326]`

**Errors/status:** any `dirstat`/`open`/`dirreadall` failure prints `ls: %s: %r` and sets `errs`; exit is `exits(errs? "errors" : 0)` `[VERIFIED: …/ls.c:85, 98-100]`. `growto`'s allocation failure is `ls: malloc fail` and `exits("malloc fail")`.

**Man page:** options and the mode letters are documented at `[VERIFIED: /Users/neilskinner/code/harvey/sys/man/1/ls:34-153]`.

### `bind` — 52 lines (`sys/src/cmd/bind.c`)

- **Options:** `-a` → `MAFTER`, `-b` → `MBEFORE`, `-c` → `MCREATE`, `-q` → quiet; `ARGBEGIN` clusters them (`-bc`, `-ac`). `[VERIFIED: …/bind.c:12-27]`
- **Arity/combination checks:** exactly 2 operands, and **not** both `MAFTER` and `MBEFORE`, else `usage()`: `if(argc != 2 || (flag&MAFTER)&&(flag&MBEFORE)) usage();` `[VERIFIED: …/bind.c:29-30]`.
- **Usage:** `usage: bind [-q] [-b|-a|-c|-bc|-ac] new old`; `exits("usage")` `[VERIFIED: …/bind.c:47-51]`.
- **Failure and `-q`:** `if(bind(...) < 0){ if(qflag) exits(0); ... }` — `-q` exits **successfully and silently**. `[VERIFIED: …/bind.c:32-34]`
- **Error wording (three-way):** if `access(new,0) < 0` → `bind: <new>: <errstr>`; else if `access(old,0) < 0` → `bind: <old>: <errstr>`; else `bind <new> <old>: <errstr>`; then `exits("bind")`. `[VERIFIED: …/bind.c:35-42]`
- **The kernel's flags:** `MREPL=0, MBEFORE=1, MAFTER=2, MCREATE=4, MCACHE=0x10`, `MORDER=0x3`, `MMASK=0x37`; `bind` refuses unknown bits and the `MBEFORE|MAFTER` pair with **`bind: bad flags`** `[VERIFIED: port/src/dat.rs:85-95 — "pub const MMASK: u32 = 0x0037;"]` and `[VERIFIED: x86_64/src/syscall.rs:668-676 — "if flag & !MMASK != 0 || (flag & MORDER) == (MBEFORE | MAFTER) { return err(proc, \"bind: bad flags\"); }"]`.
- **Port note:** the tool's own usage check fires before the kernel's, so `bind -a -b x y` prints the *usage*, not `bind: bad flags`. `-q` must swallow **both** a tool-level failure (there is only one: the syscall) and any `access` result. `access(argv[0], 0)` corresponds to `std::fs::metadata` succeeding (OREAD access is the stat walk); use `fs::metadata` rather than a new seam.
- **`unmount` is a seventh tool** (52 lines, `sys/src/cmd/unmount.c`) that **no manifest stages**. D-07's `unmount` check must ride `clitest`/`std::os::r9::unmount`, not a Harvey binary.

### `mount` — 111 lines (`sys/src/cmd/mount.c`)

- **Options:** `-a` → `MAFTER`, `-b` → `MBEFORE`, `-c` → `MCREATE`, `-C` → `MCACHE`, `-k keypattern` (takes a value via `EARGF`), `-n` (no auth), `-q` (quiet). `[VERIFIED: …/mount.c:39-63]`
- **Operands:** 2 → `spec = ""`; 3 → `spec = argv[2]`; else usage. Both `MAFTER` and `MBEFORE` → usage. `[VERIFIED: …/mount.c:65-74]`
- **Service open:** `fd = open(argv[0], ORDWR)`; on failure, `-q` → `exits(0)`, else `"%s: can't open %s: %r\n"` and `exits("open")`. `[VERIFIED: …/mount.c:76-82]`
- **The `-n` / fauth split, precisely:**
  - `notify(catch)` is installed **before** the mount attempt.
  - `-n`: `rv = mount(fd, -1, argv[1], flag, spec)` — no auth descriptor.
  - otherwise: `amount0(fd, mntpt, flags, aname, keyspec)`:
    - `afd = fauth(fd, aname)` — **a syscall** (FAUTH, number 10; `libc.h` declares it) `[VERIFIED: /Users/neilskinner/code/harvey/sys/include/libc.h:685 — "extern int fauth(int, char*);"]`.
    - if `afd >= 0`: `auth_proxy(afd, amount_getkey, "proto=p9any role=client %s", keyspec)`; a null `AuthInfo` prints `"%s: auth_proxy: %r\n"` (but note it prints **to fd 2** and continues) `[VERIFIED: …/mount.c:16-23]`.
    - `rv = mount(fd, afd, mntpt, flags, aname)`; then `close(afd)`.
  - failure: `-q` → `exits(0)`, else `"%s: mount %s: %r\n"` and `exits("mount")`.
- **Usage:** `usage: mount [-a|-b] [-cnq] [-k keypattern] /srv/service dir [spec]`; `exits("usage")` `[VERIFIED: …/mount.c:106-111]`.
- **`catch`:** prints `mount: <note>` and `exits(<note>)` `[VERIFIED: …/mount.c:98-104]`.
- **What r9 can do (D-08's hard boundary):**
  - There is **no FAUTH**: `DISPATCH` leaves it `None` and the header says so — `[VERIFIED: x86_64/src/syscall.rs:138-152 — "OSEEK/FAUTH stay loud-None (the measured evidence ratified the loud gap, not a silent one)."]`. A "request authentication exactly as Harvey does" therefore cannot be a `fauth()` call; it must be the tool's own recorded refusal.
  - The kernel's `mount` refuses any `afd != -1` with exactly **`mount: auth fd unsupported this era (D-02)`** `[VERIFIED: x86_64/src/syscall.rs:865-881]`.
  - `mount` also refuses non-9P descriptors (`mount: fd is not a 9P connection`), non-ORDWR (`same`), and bad flags (`mount: bad flags`) `[VERIFIED: x86_64/src/syscall.rs:894-907]`.
  - Recommended shape: without `-n`, print one line naming the kernel's limitation (`mount: authentication unavailable: fauth is not a syscall this era` or similar) and exit with a message status, **without** calling a nonexistent syscall; with `-n`, do the donor's `open` + `mount(fd, None, ...)` and the donor's wording. `-k` is accepted, parsed, and named in the refusal. `[ASSUMED]` wording choice (A2).
- **Man page:** the shared `bind`/`mount`/`unmount` page documents `-C`, `-k`, `-n`, and `spec` `[VERIFIED: /Users/neilskinner/code/harvey/sys/man/1/bind:127-167]`.

### Donor statuses, collected

| Tool | Success | Failure statuses |
|------|---------|------------------|
| `cat` | `""` | the formatted message (`can't open …`, `error reading …`, `write error copying …`) |
| `echo` | `""` | `"write error"` |
| `ls` | `""` | `"errors"`, `"usage"`, `"malloc fail"` |
| `bind` | `""` | `"bind"`, `"usage"` |
| `mount` | `""` | `"mount"`, `"open"`, `"usage"`, the caught note's text |
| `rc` | `$status` at exit | `"error"`, parse errors' text, `"bad flags"` (usage) |

## Donor reference II — `rc`

`rc`'s portable core is `sys/src/cmd/rc/`: `rc.h` (150 lines), `syn.y` (93), `lex.c` (379), `code.c` (500), `exec.c` (1083), `glob.c` (232), `here.c` (153), `io.c` (318), `pcmd.c` (147), `pfnc.c` (76), `simple.c` (545), `subr.c` (76), `tree.c` (147), `var.c` (96), `trap.c` (37), `plan9.c` (705), `havefork.c` (239) — about five thousand lines. The startup script is `rc/lib/rcmain` (34 lines). Everything below was read in full.

### The grammar (from `syn.y`), in EBNF

`syn.y`'s precedence, lowest first: `%left IF WHILE FOR SWITCH ')' NOT`, `%left ANDAND OROR`, `%left BANG SUBSHELL`, `%left PIPE`, `%left '^'`, `%right '$' COUNT '"'`, `%left SUB`. `[VERIFIED: /Users/neilskinner/code/harvey/sys/src/cmd/rc/syn.y:4-11]`

```ebnf
line      = cmd { ( ";" | "&" ) cmd } [ ";" | "&" ] NEWLINE ;   (* & marks the preceding cmd async *)
body      = cmd { ( ";" | "&" ) cmd } [ ";" | "&" ] ;           (* inside { } or ( ) *)
brace     = "{" body "}" ;
paren     = "(" body ")" ;

cmd       = cmd "&&" cmd                                       (* lowest *)
          | cmd "||" cmd
          | "!" cmd
          | "@" cmd                                             (* subshell *)
          | cmd "|" cmd                                         (* highest binary; left-assoc *)
          | "if" paren cmd
          | "if" "not" cmd
          | "for" "(" word [ "in" words ] ")" cmd
          | "while" paren cmd
          | "switch" word brace
          | "~" word words
          | "fn" words [ brace ]                                (* fn name; or fn name { body } *)
          | brace [ epilog ]
          | redir cmd
          | assign cmd
          | simple ;

epilog    = { redir } ;                                         (* redirs after a brace attach to it *)
redir     = REDIR word                                          (* HERE gets the here-doc name injected *)
          | DUP ;                                               (* >[n=m] / >[n=] *)

simple    = first { word | redir } ;
first     = comword { "^" word } ;

assign    = first "=" word ;

word      = keyword | comword | word "^" word ;
comword   = "$" word
          | "$" word "(" words ")"                              (* lexer emits SUB for the "(" after a word *)
          | "\"" word                                           (* $"...": lexer emits '"' for $ followed by " *)
          | COUNT word                                          (* $#... *)
          | WORD
          | "`" brace
          | "`" word brace                                      (* `split{...} *)
          | "(" words ")"
          | REDIR brace ;                                       (* <{...} / >{...}: lexer retypes to PIPEFD *)
words     = { word } ;
keyword   = "for" | "in" | "while" | "if" | "not" | "~" | "!" | "@" | "switch" | "fn" ;
```

Notes that the EBNF cannot show and the parser must implement:

1. **Free carets are inserted by the lexer**, not the parser: when the previous token was a word (`lastword`), a following `(` becomes `SUB` (subscript — only valid after `$name`), and a following word-start character (`wordchr`, `'`, `` ` ``, `$`, `"`) causes a synthetic `^` token. `[VERIFIED: …/lex.c:193-211 — "if(lastword){ lastword = 0; if(d=='('){ advance(); strcpy(tok, \"( [SUB]\"); return SUB; } if(wordchr(d) || d=='\\'' || d=='`' || d=='$' || d=='\"'){ strcpy(tok, \"^\"); return '^'; } }"]`
2. **`=` is not a word character** (`wordchr` excludes `=`, `[VERIFIED: …/lex.c:8-13 — "(c >= Runeself || strchr(\"\\n \\t#;&|^$=`'{}()<>\", c) == nil)"]`), so `echo x=$y` is a syntax error unless quoted. The `build/x86_64/root-tree/rc/bin/cpurc` header states the same measured rule.
3. **`$` followed by an identifier uses `idchr`** for the name, which admits `*` and most punctuation except `!"#$%&'()+,-./:;<=>?@[\\]^`{|}~`; this is why `$x^y` needs the caret and `$stem.c` implicitly inserts one. `[VERIFIED: …/lex.c:19-30]`
4. **Redirection tokens are read by one routine** that also parses the `[fd]`/`[fd=fd]`/`[fd=]` decorations and sets `rtype`/`fd0`/`fd1`; `>[3=1]` stores first-number→`fd1`, second→`fd0`, then `Xdup` does `Dup(fd0, fd1)`. `[VERIFIED: …/lex.c:246-333]`
5. **`|`/`&&`/`||` skip following newlines** (`skipnl`), so a pipeline or conditional may break after the operator. `[VERIFIED: …/lex.c:241-244, 330-333]`
6. **Single quotes** are the only quoting; `''` is one quote; there is no escape inside quotes. `[VERIFIED: …/lex.c:334-355]`
7. **Glob metacharacters are encoded in the word bytes**: `*`, `[`, `?` and a literal `\001` are each prefixed with `GLOB` (`'\001'`) as the lexer copies them. `[VERIFIED: …/lex.c:362-368]` and `[VERIFIED: …/rc.h:115-123 — "#define GLOB '\\001'"]`. `deglob` strips the marks before a name is used literally.
8. **Keywords are recognised only as whole unquoted words** (`klook`), which is why `echo 'if'` prints `if`. `[VERIFIED: …/var.c:51-63]`
9. **`pcmd`-computed source text** is attached to every `SIMPLE` node (`simplemung` stores `pfmt("%t")`), and function definitions store the same text for `/env/fn#name` and `whatis`. `[VERIFIED: …/tree.c:105-125]`

### The lexer/reader (`lex.c`, `io.c`)

- Input is read as **runes** through `rutf(cmdfd)`; a malformed sequence yields `Runeerror`. `[VERIFIED: …/io.c:86-117]`
- `\` + newline becomes a space; any other `\` is a literal backslash and the next byte is peeked (backslash is otherwise not special). `[VERIFIED: …/lex.c:80-97]`
- `#` starts a comment to newline unless `inquote`; `skipwhite` handles it. `[VERIFIED: …/lex.c:116-139]`
- `-v` echoes input to fd 2 after two `.` commands; `-V` echoes always. `[VERIFIED: …/lex.c:95 — "else if(flag['V'] || ndot>=2 && flag['v']) pchr(err, c);"]`
- The prompt is printed before the first character of a line when `doprompt` and `iflag`; the first prompt string is `$prompt(1)` and each later one `$prompt(2)`. `[VERIFIED: …/lex.c:99-114]`

### Expansion model

Words are **lists of byte strings**. Every expansion produces a list; concatenation combines lists:

- `$name` → the variable's list (`Xdol`); `$n` for a decimal `n` → `$*(n)` or empty. `[VERIFIED: …/exec.c:673-699]`
- `$#name` → a one-word list holding the count; `$#n` → `1`/`0` for `$*`. `[VERIFIED: …/exec.c:809-840]`
- `$"name` → one word, the components joined with single spaces; zero components → `""`. `[VERIFIED: …/exec.c:701-740]`
- `$name(...)` → subscripts, origin 1; elements separated by blanks; `m-n` and `m-` ranges; out-of-range subscripts are dropped. `[VERIFIED: …/exec.c:758-807]`
- `^` (written or free) → concatenation: equal lengths pair; otherwise one side must be a single element and the other non-empty, and concatenation distributes; an empty side is a "null list" error. `[VERIFIED: …/exec.c:602-639]`
- `` `{cmd} `` → run `cmd`, read its stdout, split into words on **each rune of `$ifs`** (default space/tab/newline); `` `split{cmd} `` uses the literal `split` string as the separator set. `[VERIFIED: …/havefork.c:77-152]`; `$ifs` default is established by `rcmain`: `[VERIFIED: /Users/neilskinner/code/harvey/rc/lib/rcmain:3 — "if(~ $#ifs 0) ifs=' \t\\n'"]`
- **Globbing happens after all other expansion and after assignment/word-building**: `globlist()` is called in `Xsimple`, `Xassign`, `Xlocal`, `Xfn`, and after `Xmark`+`Xglob` for redirection targets. `[VERIFIED: …/glob.c:210-232]` and `[VERIFIED: …/simple.c:27]`. The glob algorithm walks the pattern's components, matches each with `matchfn` (`.`/`..` only matched by a leading `.`), recurses into directories, sorts matches with `strcmp`, and on no match keeps the literal (with marks removed). `[VERIFIED: …/glob.c:46-113, 137-208]`
- `~ subject pat...` and `switch` use the same matcher **without** the file-name `.`/`/` restrictions; `~` sets `$status` to `""` on a match and `"no match"` otherwise. `[VERIFIED: …/exec.c:564-579]`

### Execution

- **Simple command** (`Xsimple`): glob the words; empty → `"empty argument list"`; a function of that name runs in a new thread with `$*` set to the remaining words; otherwise `builtin` (a prefix keyword) bypasses functions; otherwise a builtin; otherwise fork+exec. `[VERIFIED: …/simple.c:19-74]`
- **Exit-next optimisation:** if the next opcode is `Xexit` (after redirections), `rc` executes **in place** rather than fork+wait: `pushword("exec"); execexec(); Xexit();`. `[VERIFIED: …/simple.c:11-17, 54-59]`
- **Fork+exec:** `execforkexec()` forks, in the child does `pushword("exec"); execexec();`; if exec returns, the child's status becomes `"can't exec: " + errstr` and it exits. The parent waits (interrupts do not break the wait). `[VERIFIED: …/havefork.c:218-239]` and `[VERIFIED: …/simple.c:60-72]`
- **`exec` builtin:** apply `doredir`, then `Execute(words, searchpath(first))` — no fork. `[VERIFIED: …/simple.c:129-140]`
- **Path search:** a word beginning with `/`, `#`, `./`, `../` or with `$path` empty is used as written; otherwise each `$path` element is prefixed. The first successful `exec` wins; allocation/i/o failures stop the search; the **first** candidate's error is kept for the diagnostic. `[VERIFIED: …/simple.c:116-127]` and `[VERIFIED: …/plan9.c:357-410]`
- **Diagnostic on failed exec:** `pfmt(err, "%s: %s\n", argv[1], errstr)` — the command name and the kernel's reason; the child's status is `"can't exec: <reason>"`. `[VERIFIED: …/plan9.c:408]`
- **Redirections:** each `redir`/`DUP` pushes a frame with `type` (`REDIR`→open, `DUP`→dup/close) and target fd; `doredir` walks the stack **in reverse push order** so left-to-right source order is applied, and dup failures are fatal (`"rc: can't dup %d to %d: %r"`, exit `"error"`). `[VERIFIED: …/simple.c:84-114]` and `[VERIFIED: …/exec.c:459-476]`
- **Pipes:** `Xpipe` creates a pipe, forks the **left** side into a child, and runs the **right** side in a new thread of the parent, each with one end pushed as a redirection; the parent records the left pid and waits for it at `Xpipewait`, setting `$status` to `left "|" right`. `[VERIFIED: …/havefork.c:39-71]` and `[VERIFIED: …/exec.c:934-947]`
- **`&`:** `Xasync` opens `/dev/null`, rforks `RFFDG|RFPROC|RFNOTEG`, the child clears the wait-pid list and runs the body with stdin from `/dev/null`; the parent sets `$apid` and continues. `[VERIFIED: …/havefork.c:8-37]`
- **`@`:** `Xsubshell` forks, child runs body, parent waits. `[VERIFIED: …/havefork.c:197-216]`
- **`<{cmd}` / `>{cmd}`:** `Xpipefd` creates a pipe, forks the command to one end, pushes the other end's name `/fd/<n>` as a word. `[VERIFIED: …/havefork.c:154-195]` and `[VERIFIED: …/plan9.c:28 — "char *Fdprefix = \"/fd/\";"]`
- **Here documents:** at **compile** time (`compile()` → `readhere()`), every here tag allocated a temp path `/tmp/hereXXXX.XXXX` (pid, serial), the body lines are read from the current command fd until the tag line, `$` substitution is done unless the tag was quoted, the text is written to the temp file, and `Xdelhere` unlinks it when the command runs. `[VERIFIED: …/here.c:23-41, 49-93]` and `[VERIFIED: …/code.c:40-56]`
- **`-e`:** `compile(t)` is called with `eflag` when `flag['e']`; `Xeflag` exits on a false status after simple/subshell/twiddle; `eflagok` suppresses it during `eval`/`.` startup. `[VERIFIED: …/code.c:40-56, 226-228]` and `[VERIFIED: …/exec.c:342-346]`
- **`-x`:** prints the command's words to fd 2 before executing a simple command. `[VERIFIED: …/simple.c:33-34]`

### Builtins (`plan9.c:35-48`)

`[VERIFIED: …/plan9.c:35-48 — "builtin Builtin[] = { \"cd\", execcd, \"whatis\", execwhatis, \"eval\", execeval, \"exec\", execexec, \"exit\", execexit, \"shift\", execshift, \"wait\", execwait, \".\", execdot, \"finit\", execfinit, \"flag\", execflag, \"rfork\", execnewpgrp, 0 };"]`

| Builtin | Semantics (donor) | Evidence |
|---------|-------------------|----------|
| `cd [dir]` | no arg → `$home`; searches `$cdpath` (empty component = as-is); prints `Can't cd <dir>: %r` on failure; status starts `"can't cd"` | `simple.c:190-238` |
| `whatis name...` | variable → `name=value` / `name=(v1 v2)`; function → `fn name <source>`; builtin → `builtin name`; else first executable on `$path`, else `<name>: not found` and status `"not found"` | `simple.c:457-528` |
| `eval arg...` | join with spaces, read as rc input (`execcmds(opencore(...))`), `eflagok=1` | `simple.c:319-342` |
| `exec cmd...` | `doredir` then `Execute` in the current process | `simple.c:129-140` |
| `exit [status]` | 3+ words → usage message then exit; 2 → set status then exit; 1 → exit with current `$status` | `simple.c:240-250` |
| `shift [n]` | drop the first n (default 1) words of `$*`; status `""` | `simple.c:252-281` |
| `wait [pid]` | `Waitfor(pid,0)`; no pid → `Waitfor(-1,0)` (any/all) | `simple.c:530-545` |
| `. [-i] file [args]` | search `$path` for the file; new thread with `$0`=file and `$*`=args; `-i` makes it interactive; `ndot++` | `simple.c:345-427` |
| `finit` | open `/env`, read every `fn#name` entry and execute it as rc code (functions defined in the environment) | `plan9.c:184-235` |
| `flag letter [+-]` | test (`""`/`"flag not set"`), set, or clear a command-line flag | `simple.c:429-455` |
| `rfork [nNeEsfFm]` | no arg → `RFENVG\|RFNAMEG\|RFNOTEG`; letters map to flags; bad letters → `Usage: %s [fnesFNEm]` and status `"rfork usage"`; `rfork()` failure → `"rc: %s failed"` and status `"rfork failed"` | `plan9.c:50-98` |

`builtin cmd ...` is a **keyword-like prefix** handled inside `Xsimple`, not an entry in `Builtin[]`: it pops the word and re-dispatches with functions ignored. `[VERIFIED: …/simple.c:39-53]`

### Startup, flags, and the environment

`main` (`exec.c:173-230`):

1. `err = openfd(2)`.
2. `ARGBEGIN` accepts `d e i l p r s v x I V` as flags and `c m` as `EARGF` values; a repeated `c`/`m` → usage; any other letter → usage: `Usage: rc [-srdiIlxepvV] [-c arg] [-m command] [file [arg ...]]`, status `"bad flags"`. `[VERIFIED: …/exec.c:158-196]`
3. `argv0` defaults to `"rc"`; a leading `-` on `argv0` forces `-l`.
4. `-I` clears `-i`; otherwise `-i` is forced when there are no operands and `Isatty(0)`.
5. `kinit(); Trapinit(); Vinit();` then `$pid = getpid()`, `$cflag = -c value or empty`, `$rcname = argv0`.
6. `loadboot(...)`: fabricates `* = $*; . <rcmain> $*; exit` — **`-c` still loads rcmain**, which evals `$cflag`. `[VERIFIED: …/exec.c:130-156]`
7. `start(bootstrap, 1, 0)`, push the operands as `$*`, run the opcode loop, calling `dotrap()` after every opcode when `ntrap != 0`.

`Vinit` reads `/env` as files: each entry's bytes are split into words on `NUL`; entries named `fn#…` are skipped. `[VERIFIED: …/plan9.c:128-180]`
`addenv` writes a changed variable as `/env/<name>` with every word followed by a NUL, and a changed function as `/env/fn#<name>` containing `fn <quoted name> <source>\n`; `Updenv()` runs before every exec and at exit. `[VERIFIED: …/plan9.c:280-325]`
`Isatty(fd)` is `fd2path` + a name test (`/dev/cons`, or a path ending `/dev/cons`). `[VERIFIED: …/plan9.c:624-638]`

`rcmain` (`rc/lib/rcmain`, staged verbatim as `/rc/lib/rcmain`) does, in order: default `home=/`; default `ifs=' \t\n'`; `prompt` default `('% ' '\t')` (or append `'\t'` if one component); `broken! ` when `$rcname` matches `?.out`; `if(flag p) path=/bin`; `if not { finit; if(~ $#path 0) path=(. /bin) }`; `fn sigexit`; `if(! ~ $#cflag 0){ login profile; status=''; eval $cflag }`; `if not if(flag i){ ... . -i '#d/0' }`; `if not if(~ $#* 0) . '#d/0'`; `if not{ status=''; . $* }`; `exit $status`. `[VERIFIED: /Users/neilskinner/code/harvey/rc/lib/rcmain:1-34]`

**`/env` is read raw, not through `std::env`.** The std's `std::env` deliberately turns an embedded NUL into a space (`[VERIFIED: …/sys/env/r9.rs:93-109 — "for byte in &mut value { if *byte == 0 { *byte = b' '; } }"]`), which would turn `path=(. /bin)` into one word. `rc` must implement its own `/env` reader (raw `read_dir` + file bytes) and its own writer (`create` + NUL-separated bytes) — both are public `std::fs`; no new seam is needed.

### Notes and traps

- `Trapinit()` = `notify(notifyf)`; `notifyf` matches the note against `syssigname` prefixes (`exit`, `hangup`, `interrupt`, `quit`, `alarm`, `kill`, `sys: fp: `, `term`), sets `interrupted` for anything not `sys: `-prefixed, increments `trap[i]`/`ntrap` (except a repeat `interrupt` while one is pending), aborts after 32, and answers `NCONT`; unknown notes print `rc: note: %s` and answer `NDFLT`. `[VERIFIED: …/plan9.c:522-552]`
- `dotrap` runs after each opcode: for each pending trap, a function named `Signame[i]` (`sigexit`, `sighup`, `sigint`, `sigquit`, `sigalarm`, `sigkill`, `sigfpe`, `sigterm`) runs as a trap body with `$*` saved; `sigint`/`sigquit` with no function unwind threads to the interactive loop; anything else exits. `[VERIFIED: …/trap.c:7-37]` and `[VERIFIED: …/plan9.c:11-26]`
- `Xexit` runs `sigexit`'s function once (if defined) before `Exit(getstatus())`. `[VERIFIED: …/exec.c:348-369]`
- On r9, DEL posts exactly `"interrupt"` to the note groups of the procs reading the console, and the read returns `-1`/`"interrupted"`; rc's Eintr path discards the partial parse and re-prompts. `[VERIFIED: port/src/devcons.rs:1118-1123]` and `[VERIFIED: port/src/devcons.rs:1461-1467 — "(hooks.post_group)(&readers, b\"interrupt\"); ... return Err(\"interrupted\");"]`

### Status, pids, jobs

- `$status` is a one-word list; a command's status is its wait message (`Waitmsg.msg`). `truestatus` is true when every byte is `0` or `|` (empty is true). `[VERIFIED: …/exec.c:1040-1055]`
- Pipeline status is `concstatus(left, right)` = `left + "|" + right` (truncated at `NSTATUS`). `[VERIFIED: …/exec.c:920-932, 934-947]`
- `$pid` = `getpid()`; `$apid` is set by `&`; `$cflag`, `$rcname` at startup. `[VERIFIED: …/exec.c:211-214]`
- `Waitfor(pid, always)` awaits **any** child; a record for the waited pid becomes `$status`; records for other pids are stored in the waiting thread's `status` slot; `"interrupted"` returns -1 so the caller retries. `[VERIFIED: …/plan9.c:237-268]`
- `execforkexec` and `Xpipe`/`Xasync` push pids into a wait-pid list by hand (`addwaitpid`/`delwaitpid`/`havewaitpid`), because Plan 9's `await` is any-child. `[VERIFIED: …/plan9.c:660-698]`

### `/fd/N` and `#d/0` — the two descriptor-name idioms

- `#d/N` is a **dup of the caller's descriptor N**, made by opening the dup device: it shares the channel (and therefore the file offset / pipe end) with fd N. rcmain uses `. -i '#d/0'` and `. '#d/0'` to read stdin as a script `[VERIFIED: /Users/neilskinner/code/harvey/rc/lib/rcmain:27, 29]`. The std's `srvtest` doc records the sharing: `"#d/N is a dup of the calling process's fd N, so a read through it begins where the File's stopped"` `[VERIFIED: sys/src/libstd_r9/examples/srvtest/src/main.rs:29-31]`.
- `/fd/N` is how `<{cmd}`/`>{cmd}` hand a pipe end to a command: `Fdprefix = "/fd/"`, `inttoascii(name+strlen(name), mainfd)`, `pushword(name)` `[VERIFIED: …/plan9.c:28]` and `[VERIFIED: …/havefork.c:185-191]`. It resolves only where `/fd` is bound to `#d` (the boot namespace does: `bind #d /fd` `[VERIFIED: /Users/neilskinner/code/harvey/build/x86_64/root-tree/lib/namespace:20]`).
- In the port both are **ordinary path strings**: `#d/0` is just a name the kernel's namec walks to the dup device, and `/fd/N` is a name the child opens. No special API is needed; what is needed is (a) the fd stays open in the child (Pitfall 2) and (b) rc does not read ahead on `#d/0` (Pitfall 4, since a second open shares the offset).

### The minimal `Sys` trait for a host-testable core

The core must own the language; the shell owns the process. From the donor's calls, the trait needs exactly:

```rust
pub trait Sys {
    // files and descriptors
    fn open(&mut self, name: &[u8], mode: OpenMode) -> io::Result<Fd>;
    fn create(&mut self, name: &[u8], mode: OpenMode, perm: u32) -> io::Result<Fd>;
    fn close(&mut self, fd: Fd) -> io::Result<()>;
    fn read(&mut self, fd: Fd, buf: &mut [u8]) -> io::Result<usize>;
    fn write(&mut self, fd: Fd, buf: &[u8]) -> io::Result<usize>;
    fn seek(&mut self, fd: Fd, off: i64, base: u32) -> io::Result<u64>;
    fn dup(&mut self, old: Fd, new: i32) -> io::Result<Fd>;
    fn pipe(&mut self) -> io::Result<(Fd, Fd)>;
    fn remove(&mut self, name: &[u8]) -> io::Result<()>;
    // processes
    fn fork(&mut self, child: Child) -> io::Result<u32>;   // Child = an enum/box the shell runs
    fn exec(&mut self, argv: &[Vec<u8>]) -> io::Error;      // returns only on failure
    fn wait(&mut self) -> io::Result<Option<(u32, Vec<u8>)>>;
    fn rfork_self(&mut self, flags: u32) -> io::Result<()>;
    fn getpid(&mut self) -> u32;
    // name of an fd (for `/fd/N` and Isatty)
    fn fd2path(&mut self, fd: Fd) -> io::Result<Vec<u8>>;
    // environment, raw (NULs preserved)
    fn env_list(&mut self) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>>;
    fn env_get(&mut self, name: &[u8]) -> io::Result<Option<Vec<u8>>>;
    fn env_set(&mut self, name: &[u8], value: &[u8]) -> io::Result<()>;
    fn env_remove(&mut self, name: &[u8]) -> io::Result<()>;
    // directory and stat for globbing / path search / `whatis`
    fn stat(&mut self, name: &[u8]) -> io::Result<Stat>;
    fn read_dir(&mut self, name: &[u8]) -> io::Result<Vec<Vec<u8>>>;
    // notes
    fn on_note(&mut self, handler: fn(&[u8]) -> NoteAction) -> io::Result<()>;
    // exit
    fn exits(&mut self, status: &[u8]) -> !;
    // error text
    fn errstr(&mut self) -> Vec<u8>;
}
```

Rationale for each group is in the donor citations above; `bind`/`mount` are **not** in the trait (rc never calls them — the donor's `Builtin[]` has no bind/mount; `/lib/namespace`'s bind/mount verbs are executed by libauth's `nsop`, not by rc). `open`/`create` need `OCEXEC` only if rc reproduces `cd`'s `/dev/wdir` write (`simple.c:158-171`), which opens with `OWRITE|OCEXEC`; the core can skip `/dev/wdir` as a no-op if the device is absent (the write is guarded by `wdirfd >= 0`).

**Shape recommendation:** make `Child` a data description rather than a closure — `enum Child { Exec { argv, redirs }, Run(Rc<Ast>) }` — so the host mock can record it and return a fake pid/status deterministically, and the r9 shell can implement it as `unsafe { os::r9::fork(move || { apply(redirs); match child { ... } }) }`.

### What the staged scripts actually exercise (the live acceptance list)

`/lib/namespace` is **not** run through rc: init's `newns(user,0)` parses it in libauth (`nsfile` → `splitargs` → `nsop`) and calls `bind`/`mount`/`cd` itself. `[VERIFIED: /Users/neilskinner/code/harvey/sys/src/libauth/newns.c:90-111, 144-217]`. So the boot does not need `/bin/bind` or `/bin/mount` — a fact that explains why neither is staged and why `cat /lib/namespace` still passes.

`rc/lib/rcmain` (CLI-01's proof file) uses: `if(~ $#var 0)`, `switch`/`case`, array assignment `prompt=('% ' '\t')`, `if(flag p)`, `if not { ... }`, `fn name` (empty body), `if(! ~ $#cflag 0)`, `flag l`, `. file`, `eval $cflag`, `. -i '#d/0'`, `exit $status`. All are in D-05's scope.

The x86_64 cpu leg runs `build/x86_64/root-tree/rc/bin/cpurc` **under rc** and asserts its ladder. That file states its own dialect and uses, beyond rcmain: `for(d in /net/tcp/[0-9]*)` (glob in a `for` list), `$man(1)` subscripts, `~ $"loc *!^$2`, `$#n`, `if(! ~ ...)`, `if not echo ...`, `fn name { ... }`, nested same-line `if(...){...}` up to six deep, `` `{cmd args...} `` with quoted args and an inner `>[2]/dev/null`, `&`, `$"srvuser` inside a `^` chain, whole-word assignment `nvram=/adm/nvram`, and `exit`. It is the strongest single live test of the Rust `rc`. `[VERIFIED: /Users/neilskinner/code/harvey/build/x86_64/root-tree/rc/bin/cpurc:73-302 — e.g. ":73-82" fn svc_waitpath, ":92-101" the `for` + glob + `$"loc`, ":261" the `$"srvuser^...` chain]`

### Host oracle (D-10) — what it can and cannot prove

plan9port's `rc` was run this session and behaves correctly for: functions, `for`, `if`/`if not`, `~`, subscripts (`$x(2)`, `$x(2-)`), `$#`, `$"`, backquotes, `^`, pipes, `<>`-free redirections, here documents, single quotes, keyword quoting, and globbing. Verified outputs included `x=(a b c); echo $#x $x(2) $x(2-) $"x` → `3 b b c a b c`, `` y=`{echo p q}; echo $#y `` → `2`, and `cmp <{echo a} <{echo a}` → `same`.

It **cannot** prove: `$status` text (it is a Unix exit code: `false` gives `"1"`), `finit`/`/env` round-trip (Unix `environ`), `rfork`, `#d/0`, `/fd/N` (it uses `/dev/fd/`), `>[n=m]`? (it does support fd dups), the `/tmp/here` path (Unix `/tmp` works), or the interactive prompt. `[ASSUMED]` that its coverage of the remaining language is sufficient (A5). Harvey's `rc/test` directory **does not exist in the checkout** (`find $H -path '*rc/test*'` is empty); its `*.6`/`*.7` files under `sys/src/cmd/rc/` are compiled binaries/objects, not tests. So D-10's "Harvey's own test material" reduces to `rcmain`, the staged `rc/bin` scripts and the gates; plan for plan9port + a table of golden token/expansion/status cases in the core.

## Architecture Patterns

### System Architecture Diagram (data flow, not files)

```
                        ┌──────────────────────────── r9 kernel ───────────────────────────┐
                        │  namec/bind/mount table   ·   rfork/exec/await   ·   notes        │
                        │  #c #d #e #s #p #| #I     ·   #e (env) files     ·   devcons DEL   │
                        └───────▲──────────▲───────────────▲──────────────────▲──────────────┘
                                │          │               │              │
                     BIND/UNMOUNT   MOUNT  │        RFORK/EXEC/AWAIT   NOTIFY/NOTED
                                │          │               │              │
   argv/bytes ──►  shell (main.rs, <50 lines)  ──►  std / std::os::r9 overlay  ──► kernel
                        │                    │
                        │  injected I/O      │  pure core (lib.rs, host-tested)
                        ▼                    ▼
                 files, stdin/stdout   ┌────────────────────────────────────────────┐
                 stderr, /env          │ cat:  copy loop + 3 messages               │
                                      │ echo: "-n" + blank-join                     │
                                      │ ls:   flags → scan → sort → width → format  │
                                      │ bind: flags → bind() → 3-way error          │
                                      │ mount: open → (-n ? mount : auth refusal)   │
                                      │ rc:   bytes → lexer → parser → AST →        │
                                      │       expand/glob → execute via Sys         │
                                      └────────────────────────────────────────────┘
                                                        │
                        ┌───────────────────────────────┴─────────────────────────────┐
                        ▼                                                             ▼
              host tests (mock Sys / in-memory readers)              r9 shell (real Sys)
                        │                                                             │
                        └──────────────► cargo xtask test-user ◄──────────────────────┘
                                                        │
                                          cargo xtask image --arch … --image …
                                                        │
                                   ┌────────────────────┴────────────────────┐
                                   ▼                                         ▼
                        target/images/x86_64/chain.paq            target/images/aarch64/bootfs.paq
                                   │                                         │
                        qemu-system-x86_64 (TCG/KVM)              qemu-system-aarch64 (HVF/TCG)
                                   │                                         │
                    gates/x86_64/smoke-r9.expect               gates/aarch64/smoke-r9.expect
                    (echo/ls/cat/DEL/sweep + cpu cpurc)         (echo/ls/cat/DEL/sweep)
```

### Pattern 1 — Pure core, thin shell (the `wc` template, D-01)

**What:** each tool is `sys/src/libstd_r9/examples/<tool>/` with a `[workspace]` of its own, a `src/lib.rs` that owns all logic and unit tests, and a `src/main.rs` that only wires `args_os`, the standard streams, and the real `Sys`/files.

**When to use:** every tool in this phase. `wc` is the precedent: `[VERIFIED: sys/src/libstd_r9/examples/wc/Cargo.toml:10-16 — "[workspace] ... r9-cmdlib = { path = \"../cmdlib\" }"]`, `[VERIFIED: sys/src/libstd_r9/examples/wc/src/main.rs:20-29 — "fn main() -> ExitCode { let args: Vec<String> = std::env::args().skip(1).collect(); ... }"]`.

**Two corrections to the template as `wc` used it:**

1. `std::env::args()` **panics on non-UTF-8 arguments**; `cat`, `ls`, `bind` and `mount` must accept arbitrary bytes. Use `args_os()` and keep the core on `&[OsString]`/`&[u8]`.
2. `r9_cmdlib::ArgParser::new` takes `&[String]` (`[VERIFIED: sys/src/libstd_r9/examples/cmdlib/src/arg.rs:66-86 — "pub struct ArgParser<'a> { args: &'a [String], ... }"]`), so byte-clean tools either parse flags over `OsString` themselves or the leading plan extends `ArgParser` to `&[OsString]` (letters are ASCII by `ARGBEGIN`'s rule; operands stay bytes). D-02 permits this as a shared pure helper.

### Pattern 2 — The leading std plan (D-03) as a single reviewed diff

**What:** one plan that lands all four seams (+ the `FileAttr` tail and the `aname` byte handling) with:
- host pins in `sys/src/libstd_r9/tests/stdsuite/` (a new `os_r9.rs` case per seam) and/or in the overlay file's `#[cfg(test)]` where the lint policy allows;
- `cargo xtask test` green (it runs `cargo test --package xtask`, whose `overlay_lints` test reads the whole overlay — `[VERIFIED: xtask/src/overlay_lints.rs:443-455 — "assert_eq!(findings(&root), Vec::<String>::new());"]`);
- one live check that exercises all four: a `stdsuite` test or a small addition to `srvtest` (fork/exec/note/metadata).

**Ordering:** the seam plan must land before any tool plan, because D-01's shells compile against it.

### Pattern 3 — rc as an AST interpreter with an injected `Sys`

**What:** modules in `rc/src/lib.rs` (or `lib.rs` + private modules) mirroring the donor's responsibilities:

| Module | Donor counterpart | Content |
|--------|-------------------|---------|
| `lex` | `lex.c` | rune reader, `wordchr`/`idchr`, free carets, glob marks, quotes, redir tokens, comments, prompts |
| `parse` | `syn.y` + `tree.c` | recursive descent over the precedence table; `mung`/`epimung`/`simplemung` equivalents; here-tag collection |
| `word`/`expand` | `exec.c` (`Xdol`, `Xqdol`, `Xcount`, `Xsub`, `Xconc`), `glob.c` | lists of byte words, subscripts, concatenation, glob matching and sorting |
| `here` | `here.c` | here-doc collection at compile time, substitution, temp naming |
| `interp` | `exec.c` + `havefork.c` + `simple.c` | statement execution, redirection stack, pipes, async, subshell, backquote, pipefd, `-e`/`-x` |
| `builtins` | `plan9.c`/`simple.c` | the eleven builtins + `builtin` prefix |
| `env` | `plan9.c` (`Vinit`/`addenv`) | raw `/env` read/write, `fn#` round-trip |
| `trap` | `trap.c` + `notifyf` | atomic trap counts, `dotrap` on the main loop |
| `sys` | the trait | the shell boundary |

**When to use:** always for rc (D-04 locked).

**Key design constraint:** the interpreter must be **single-threaded** at the point of any `fork`; `os::r9::fork` is `unsafe` precisely because another thread's lock would be held by nobody in the child (`[VERIFIED: …/os/r9/mod.rs:368-378 — "The child is the whole of this process's memory as it stood at the call. With another thread running, what holds — a lock, the allocator, a buffer half written — is held in the copy by nobody ..."]`). rc uses no `std::thread`, and (per Pattern 4) no `Command`, so this holds.

### Pattern 4 — rc's children: `fork` + `CommandExt::exec`, never `Command::spawn`

**What:** `Sys::fork` in the r9 shell is `unsafe { std::os::r9::fork(|| { apply_redirs(); if async { rfork_self(RFNOTEG)?; } exec_or_run(); }) }`; `exec` is `Command::new(argv[0]).args(...).exec()`.

**Why:** see Pitfall 2. The std's spawn closes fds 3..32 and forks with `RFNOTEG`; both are wrong for a shell.

**Harvey's flags, matched exactly:** `Xasync` uses `rfork(RFFDG|RFPROC|RFNOTEG)` `[VERIFIED: …/havefork.c:18]`; `Xpipe`, `Xbackq`, `Xpipefd`, `Xsubshell`, `execforkexec` use plain `fork()` = `rfork(RFPROC|RFFDG|RFREND)` `[VERIFIED: /Users/neilskinner/code/harvey/sys/src/libc/9sys/fork.c:4-8 — "int fork(void) { return rfork(RFPROC|RFFDG|RFREND); }"]`. `std::os::r9::fork` **is** `RFPROC|RFFDG|RFREND` (`[VERIFIED: …/sys/pal/r9/rt.rs:565-567 — "pub(crate) const FORK: usize = raw::RFPROC | raw::RFFDG | raw::RFREND;"]`), so the mapping is exact: use `fork` for everything, then `rfork_self(Rfork::RFNOTEG)` in the async child. **Confirmed the child-side re-group is enough:** the kernel's non-`RFPROC` arm applies `RFNOTEG` to the caller (`[VERIFIED: aarch64/src/syscall.rs:2018-2024 — "if flag & RFNOTEG != 0 { proc::rfork_noteg_split(proc); }"]`), and `RFNOTEG` is in `RFORK_SUPPORTED` (mask `0xc3c7f` — `[VERIFIED: x86_64/src/syscall.rs:3751]`).

### Pattern 5 — Notes: record in the handler, act in the loop

**What:** `on_note` installs a `fn(&[u8]) -> Action` that only does atomic stores (`interrupted`, `trap[i]`, `ntrap`); the interpreter calls `dotrap()` between statements. This is Harvey's `notifyf`/`dotrap` split and avoids taking a lock or allocating on the interrupted thread's stack.

**When to use:** rc (interrupt/trap); mount (catch). Other tools install no handler.

### Pattern 6 — `ls` as a scan → group → sort → measure → format pipeline

**What:** a pure core with `Entry { name, prefix, stat }`, an `output(groups)` that mirrors `output()`/`dowidths()`/`format()`/`compar()`, and injected `stat`/`read_dir`/writers. The formatting helpers (`dirmodefmt`, `asciitime`, `needsrcquote`) are pure functions with byte-exact pins; the quoting helper may live in `r9-cmdlib` (D-02) because `rc`'s `%q` and `ls`'s default quoting are the same rule (`needsrcquote`).

### Recommended Project Structure

```
sys/src/libstd_r9/examples/
├── cmdlib/                 # existing: ArgParser, tokenize, quote (+ cleanname? quoting?)
├── cat/     Cargo.toml  src/lib.rs  src/main.rs
├── echo/    Cargo.toml  src/lib.rs  src/main.rs
├── ls/      Cargo.toml  src/lib.rs  src/main.rs
├── bind/    Cargo.toml  src/lib.rs  src/main.rs   # r9-only shell (os::r9)
├── mount/   Cargo.toml  src/lib.rs  src/main.rs   # r9-only shell (os::r9 + r9-9p? no: server is clitest)
├── rc/      Cargo.toml  src/lib.rs  src/main.rs   # r9-only shell
└── clitest/ Cargo.toml  src/main.rs               # the D-07 multi-step checks (rust member)
```

Rules that the legs enforce: `USER_CORES` must list every new core by name or the leg fails by omission (`[VERIFIED: xtask/src/testuser.rs:20-26, 39-49]`); `USER_SHELLS` lists only shells that build on the host (`[VERIFIED: xtask/src/testuser.rs:59-64 — "r9-only shells (`factotum`, which uses `std::os::r9`) build for r9 via `cargo xtask std`"]`); a core's tests must finish under `CORE_SECONDS_LIMIT: f64 = 1.0` with a 50 ms target (`[VERIFIED: xtask/src/testuser.rs:66-68]`).

### Anti-Patterns to Avoid

- **Building rc's children with `std::process::Command`.** Closes fds 3..32 and forks `RFNOTEG`; see Pitfall 2.
- **Using `std::env` for rc's variables.** NULs become spaces; see the `/env` section.
- **Calling `fauth`.** There is no such syscall in r9; the call would be a loud-unimplemented kill.
- **Emulating `bind`/`mount` in userland** (e.g. a private protocol for mount's auth). D-08 forbids it.
- **Porting `ls`'s `qsort` pointer tie-break literally.** It is unobservable for unique names; a stable sort by the same key is fine, but a gate must not depend on the tie-break.
- **Buffering reads from fd 0 with a large `BufReader` in rc.** A `.`, a `#d/0` re-open or a child sharing the console would lose buffered bytes; read exactly what is needed (one rune) from the raw descriptor.
- **Assuming `std::process::exit`/`ExitCode` flushes stdout.** `cleanup()` is empty; flush explicitly.
- **Writing a new overlay file under `os/r9` or `sys/pal/r9` that holds `unsafe`.** The lint policy names the floors and signature dirs (`[VERIFIED: xtask/src/overlay_lints.rs:43-59 — "FLOORS ... SIGNATURES: &[&str] = &[\"os/fd\", \"os/r9\"]"]`); `os/r9` may *declare* an `unsafe fn` but must not operate, and only `raw.rs`/`rt.rs`/`mod.rs`/alloc/TLS may hold unsafe operations.

## Runtime State Inventory

This is a port/swap rather than a rename, but the swap does replace staged artifacts. Nothing outside the repo persists:

| Category | Items Found | Action Required |
|----------|-------------|-----------------|
| Stored data | None — images are rebuilt from manifests; no guest disk/state survives a gate. | none |
| Live service config | None — no external service names any tool. | none |
| OS-registered state | None. | none |
| Secrets/env vars | None of the six tools reads a secret; `mount -k` is accepted and refused (no factotum use). | none |
| Build artifacts | `target/std/<arch>/<tool>.elf` are produced by `cargo xtask image`; stale ELFs are replaced by the same build. `target/images/<arch>/*.paq` are rebuilt per gate. | rebuild (automatic) |

**Nothing found in every category** — verified by the manifest/engine read (`xtask/src/image.rs`) and the gate scripts' `rm -f` + fresh-bake discipline.

## Don't Hand-Roll

| Problem | Don't Build | Use Instead | Why |
|---------|-------------|-------------|-----|
| Option parsing (`ARGBEGIN`/`ARGF`/`EARGF`, clustering, attached values) | a bespoke parser per tool | `r9_cmdlib::ArgParser` (extend to `&[OsString]` once) | The C quirks (value may start with `-`, `--` after a value letter is the value, late cluster letter takes the next arg) are already pinned — `[VERIFIED: …/cmdlib/src/arg.rs:34-40, 90-140]`. |
| rc quoting (`%q`) | a new escaper | `r9_cmdlib::quote_rc` / the `needsrcquote` set | Same rule as `ls`'s default quoting; one implementation, one pin. |
| `stat(5)` record decoding | a second decoder in `ls`/`rc` | `sys/fs/r9.rs`'s `record`/`FileAttr` + the new `MetadataExt` | The record layout and offsets are already verified and tested (offset 33 length is relied on by devcons too). |
| A 9P server for `mount`'s live leg | a new protocol implementation | `r9-9p` (`examples/r9-9p`) as `srvtest`/`factotum` do | `r9-9p` serves 9P2000 with a `serve` loop and a stat codec; `srvtest` already mounts it. |
| Name-space mutation | a userspace overlay/trampoline | kernel `bind`/`mount` via `std::os::r9` | The kernel owns the mount table; the tools are thin. |
| Note delivery | a signal emulation layer | kernel `NOTIFY`/`NOTED` via `on_note` | The handler frame and `NCONT` resume are kernel contracts. |
| Process wait | a pid-reaping thread pool | `std::os::r9::wait` (`await`) + rc's pid table | `await` is any-child; rc's table mirrors the donor's `waitpids`. |
| ELF linking / target specs | per-tool build scripts | `cargo xtask std` / the image step | Toolchain overlay and link script are Phase 9's. |

**Key insight:** every hard part of this phase already has a floor in the repo — the collector is the `stat` decoder, the 9P server, the fork/wait pair, the note floor, the option parser, the quoting rule and the image engine. The genuinely new logic is the *shell language*, and that is where the effort belongs.

## Images, build, gates, and venues

### What each manifest stages today (the exact swap set)

A scan of every `xtask/manifests/**/*.toml` (this session) for `/amd64/bin/<tool>` and `/arm64/bin/<tool>`:

| Tool | amd64 manifests staging a `harvey` copy | arm64 manifests | Staged at all? |
|------|------------------------------------------|-----------------|----------------|
| `cat` | `auth`, `chain`, `churn`, `cpu`, `largemem`, `mempressure`, `net`, `services`, `smpstress`, `suite`, `tier` (11) | `bootfs`, `swap`, `suite` (3) | yes |
| `echo` | same 11 | same 3 | yes |
| `ls` | same 11 | same 3 | yes |
| `rc` | same 11 | same 3 | yes |
| `bind` | `auth`, `cpu`, `net`, `services` (4) | `bootfs`, `swap`, `suite` (3) | yes |
| `mount` | **none** | **none** | **no** |

Evidence: `[VERIFIED: xtask/manifests/amd64/chain.toml:53-57 — "[[file]] path = \"/amd64/bin/cat\" source = \"harvey\" from = \"amd64/bin/cat\" mode = \"0755\""]`, `:288-292` for `rc`; `[VERIFIED: xtask/manifests/arm64/bootfs.toml:56-59 — "path = \"/arm64/bin/bind\" source = \"harvey\" from = \"arm64/bin/bind\" mode = \"0755\""]`, `:541-544` for `rc`; and no `mount` path in any manifest (`grep -rn "bin/mount" xtask/manifests/` is empty). No manifest stages a tool **file** at a path outside `/<arch>/bin/` — `cpu.toml`'s `/usr/glenda/bin` is a bare `[[dir]]` (`:615-616`), not an `rc` copy.

Two consequences:

1. **`mount` is a new member, not a swap.** The Harvey tree *does* have `amd64/bin/mount` (`-rwxr-xr-x 78271`), so an amd64 entry at `/amd64/bin/mount` **must** carry `replaces = "amd64/bin/mount"` — the engine refuses a new member whose path the Harvey tree occupies: `[VERIFIED: xtask/src/image.rs:1522-1531 — "IMAGE-PROVENANCE: ... is a new member (no `replaces`) but the Harvey tree has a file at its path ... — to stand in for it, name it in `replaces`"]`. The arm64 tree has **no** `arm64/bin/mount`, so the arm64 entry **must not** carry `replaces` (it would fail `IMAGE-PATH`: "`replaces` ... is not a file in the Harvey tree") and is instead a new member under `target/std/` — the shape `rhello`/`wc`-as-new-member use.
2. **`bind`/`mount` are absent from `chain.toml`.** CLI-02/CLI-03's "runs from the image" therefore requires *adding* entries to chain (and, for the live checks, to bootfs). For chain, `replaces` is still required (the tree has the file) even though the reference bake never staged it; the comparison then reports `r9-built:` (a rust member absent from the reference) rather than `r9-replaced:`.

**The minimum defensible swap set:** every manifest that stages the tool (the table above), so the "fallback manifest no longer lists the six tools" is literally true; plus the two new `mount` members on `chain` and `bootfs` (and, for symmetry, `swap`/`suite` on arm64 and `cpu` on amd64 if the phase wants the member everywhere). `[ASSUMED]` that this is the intended breadth (A3). `suite.toml` on both arches is **regenerated**, never hand-edited (below).

### `cargo xtask std` vs `cargo xtask image`

- `cargo xtask std --arch <a> --program <name>` builds **one** program (default `rhello`): `[VERIFIED: xtask/src/main.rs:5305-5336 — "struct StdStep { arch, program, test, verbose } ... None => xtask::std_build::build(&workspace(), self.arch, &self.program, self.verbose)?,"]`.
- `cargo xtask image --arch <a> --image <name>` builds **every `rust` member of that manifest first**, then stages and bakes: `[VERIFIED: xtask/src/main.rs:4376-4401 — "let upstream ...; for program in image::std_programs(&manifest) { ... None => { xtask::std_build::build(&ws, arch, &program, verbose)?; } }"]`. `std_programs` reads `from = "target/std/<arch>/<name>.elf"` entries and de-duplicates: `[VERIFIED: xtask/src/image.rs:2130-2143]`.
- So the correct local sequence for a swap is `cargo xtask image --arch aarch64 --image bootfs` (which builds the new ELF and bakes), not a bare `cargo xtask std`.
- `suite.toml` (both arches) is generated from `chain.toml`/`bootfs.toml` by `cargo xtask std-upstream-manifest`: `[VERIFIED: xtask/src/main.rs:5174-5212 — "let chain = read_to_string(amd64.join(\"chain.toml\"))?; let suite = std_upstream::image_manifest(&chain, ...); std::fs::write(amd64.join(\"suite.toml\"), &suite)?;"]`, and a test holds it to what the source manifest makes: `[VERIFIED: xtask/src/std_upstream.rs:905-909 — "\"suite.toml is not what chain.toml makes: `cargo xtask std-upstream-manifest` writes it again\""]`.

### The manifests' Rust-entry contract (what a swap must look like)

From `image.rs`'s provenance pass:

- a `source = "rust"` entry may not resolve into the Harvey tree (`[VERIFIED: xtask/src/image.rs:1434-1447]`);
- with `replaces`, the named file must exist in the Harvey tree (`:1448-1463`) and the staged bytes must differ from it (`:1464-1476`);
- without `replaces`, the artifact must be under `<workspace>/target/std/` and its path must not be declared by another entry, a tree entry, **or exist in the Harvey tree** (`:1483-1533`);
- `mode` defaults to 0755 when omitted (the manifest doc: `[VERIFIED: xtask/src/image.rs:21-32]`).

The `wc` precedent is the template: `[VERIFIED: xtask/manifests/amd64/chain.toml:218-222 — "[[file]] path = \"/amd64/bin/wc\" source = \"rust\" from = \"target/std/x86_64/wc.elf\" replaces = \"amd64/bin/wc\""]`. The arm64 factotum swap is the multi-manifest precedent (bootfs + swap + regenerated suite, `b126e144`).

### `--compare-reference` — how "the Harvey file is gone" is proved

`cargo xtask image --arch <a> --image <name> --compare-reference` reads `<R9_HARVEY_REFERENCE_{AMD64,ARM64}>/<image>.members`, the **reference bake's** member list, and compares path-by-path:

- assembled rust member present in the reference → `r9-replaced: <line>` (reported, not a difference) — `[VERIFIED: xtask/src/image.rs:2323-2327]`;
- assembled rust member absent from the reference → `r9-built: <line>` (reported) — `[VERIFIED: xtask/src/image.rs:2308]`;
- a reference path missing from the assembled image → `removed:` and a **failure** — `[VERIFIED: xtask/src/image.rs:2347-2351]`; a same-path non-rust member with a different size/sha → `changed:` and a failure (`:2328-2343`);
- `R9_HARVEY_REFERENCE_*` unset is a named error, never a skipped comparison — `[VERIFIED: xtask/src/main.rs:4463-4495]`.

**Therefore a swap must keep the path and the mode and change only `source`/`from` (+ `replaces`); deleting the entry would turn into `removed:`.** To prove a Harvey file is *gone*, the evidence is the `r9-replaced:` line (path kept, bytes the Rust artifact) plus the engine's `IMAGE-DRIFT`/two-way check, not a missing entry. `[ASSUMED]` that "the golden gate" (CLI-07's phrase) is exactly these gates plus `--compare-reference` (A11) — the term has no other definition in the repo.

### The two gates and what they already prove

| Gate | Image(s) | What it types/asserts today | Tool coverage |
|------|----------|-----------------------------|---------------|
| `nix run .#boot-r9-smoke` → `gates/aarch64/smoke-r9.expect` | `--image bootfs` (`nix/gates/smoke-r9.sh:162-163`) | `echo r9shell7` (two-occurrence), `ls /bin` subset `{rc ls cat echo ps}` with word anchors, `ps`, `cat /lib/namespace` containing `bind -c #e /env`, `#c/sysname` round-trip, DEL (partial `fnord`, `\x7f`, re-prompt), the fork sweep `fn f {...}` 640 `spawn` lines, `exit` → init restart, pid-warning-absent, nic-bind, hooks/unknown-device/unsupported-era absences, `#c/bintime` advancing | **echo, ls, cat, rc, DEL** |
| `nix run .#boot-r9-smoke-x64` → `gates/x86_64/smoke-r9.expect` | `--image chain` **and** `--image cpu` (`nix/gates/smoke-r9-x64.sh:182-186`) | chain leg: same sweep (`echo r9x64shell7`, `ls /bin` subset, `ps`, `cat /lib/namespace`, DEL, exit/restart, hostfwd, nic-bind); cpu leg: the real `cpurc` ladder (`PAIR-OK … DONE`), the bootconf line, the post-cpurc `% ` prompt, zero `cpurc: FAIL` | **echo, ls, cat, rc, DEL** on chain; **rc against the full `cpurc` dialect** on cpu |

Evidence: `[VERIFIED: gates/aarch64/smoke-r9.expect:210-213, 233-243, 270-278, 328-337, 349-355]`; `[VERIFIED: gates/x86_64/smoke-r9.expect:288-291, 316-326, 353-361, 410-419, 533-544]`.

**DEL semantics on r9:** DEL is never buffered; it discards the partial and posts `"interrupt"` to the note groups of the procs reading the console; the read fails `"interrupted"`. rc's Eintr path discards the parse and re-prompts. `[VERIFIED: port/src/devcons.rs:1118-1123, 1461-1467]`. The gate's `fnord` + `\x7f` + `% ` stage is the live proof (CLI-01).

### What bind/mount need that no gate has

- **`bind`**: a writable venue or a namespace-private process. The smoke gate's shell namespace is shared with every child; a `clitest` that binds must `rfork_self(RFork::RFNAMEG)` first (the `srvtest` discipline), or bind a path it can undo. Checks D-07 names: `bind -b/-a/-c`, the usage refusal (`bind -a -b x y`), the `-q` silent success, the three-way error wording, and `unmount` — **via `std::os::r9::unmount`/`clitest`, because `/amd64/bin/unmount` and `/arm64/bin/unmount` are not staged** (no manifest entry; arm64 tree has no binary).
- **`mount`**: a local Rust 9P server. Reuse `srvtest`'s shape: `pipe()`, `post_service("clitest", fd)`, then run the Rust `mount -n /srv/clitest /mnt` as a child (the child shares rc's name space, so the mount lands in rc's), read a file through `/mnt` with `cat`, then `std::os::r9::unmount(None, "/mnt")`. The auth-path check asserts the recorded refusal (no `fauth` call) and that `-k` is accepted and named. `[ASSUMED]` that a `clitest` member can carry this on both images (A10).
- **Writable `/tmp` for here docs:** the plain smoke gates do **not** mount `ramfs`; the std/suite/swap gates do (`gates/aarch64/std-r9.expect:94-97`, `gates/aarch64/std-suite.expect:224-225`, `gates/aarch64/swap-r9.expect:258-259`). If a `clitest`/`rc` check uses `<<`, it must run where `/tmp` is a ramfs (the suite/std gate venue) or the check must avoid here docs. The six staged `/rc/bin` scripts that use `<<` are not in the gated images (`grep -rl "<<" rc/bin` = 6, none staged).

### Venues (D-09)

| Venue | Reproduces | Commands |
|-------|------------|----------|
| This host (macOS arm64, HVF/TCG) | aarch64 smoke + std + suite + swap | `nix run .#boot-r9-smoke`, `.#boot-r9-std-a64`, `.#boot-r9-std-suite-a64`, `.#boot-r9-swap` (env from the flake) |
| This host, explicitly TCG | x86_64 chain+cpu (slow) | `env R9_ACCEL=tcg nix run .#boot-r9-smoke-x64` `[ASSUMED]` that it is time-viable locally (A6); CI is authoritative |
| CI `ubuntu-latest` | both arches; x86_64 is **TCG by policy** | `gates.yml`: `boot-r9-smoke` (SMP 2 and SMP 1), `boot-r9-smoke-x64-smp1` with `R9_ACCEL=tcg`, `boot-r9-std-x64`/`-suite-x64` with TCG, a64 std/suite with TCG — `[VERIFIED: .github/workflows/gates.yml:47-62, 148-158, 237-263, 268-292]` |
| Owner's Linux host with `/dev/kvm` | x86_64 KVM | `nix run .#boot-r9-smoke-x64` (default `R9_ACCEL=kvm`; no silent downgrade — `[VERIFIED: nix/gates/smoke-r9-x64.sh:153-164]`) |

`R9_HARVEY_DIR_ARM64`/`_AMD64`, `R9_HARVEY_REFERENCE_*`, `R9_MKPAQFS`, `R9_KERNEL_PKG` are supplied by the flake apps; standalone runs need them exported (the scripts fail loudly otherwise).

## Common Pitfalls

### Pitfall 1 — Output written without a newline is lost at exit
**What goes wrong:** `echo -n hi`, `cat` of a file with no trailing newline, `ls -Q` on a name… print nothing, or a truncated last line.
**Why:** r9's `Stdout` is a `LineWriter` (`[CITED: (toolchain rust-src 1.95.0) library/std/src/io/stdio.rs:608-613 — "inner: &'static ReentrantLock<RefCell<LineWriter<StdoutRaw>>>"]`), which only pushes a partial buffer on `flush()` or drop; the r9 runtime's `cleanup()` is empty (`[VERIFIED: …/sys/pal/r9/mod.rs:58-61 — "pub unsafe fn cleanup() {}"]`), and `std::process::exit`/`os::exit` skip destructors.
**How to avoid:** every shell flushes stdout (and stderr) explicitly before returning/exiting, and every core writes through an injected `Write` it does not assume is flushed. `echo`'s shell in particular must `flush()` before *and* after checking the write error.
**Warning signs:** an expect stage matches the prompt but not the output; `echo -n` produces a bare prompt. `[ASSUMED]` that the loss occurs in the guest exactly as the host semantics predict — a live `echo -n` stage settles it (A4).

### Pitfall 2 — `std::process::Command` destroys a shell's descriptors and note group
**What goes wrong:** `rc`'s `>[3=1]`, `<>[3]`, `|[3]`, `|[3=4]`, any `[n]`/`[n=m]` with `n ≥ 3`, and `<{…}`/`>{…}` (which pass `/fd/N`) stop working; DEL no longer reaches a running child.
**Why:** the std's child setup **closes fds 3..32** (`[VERIFIED: …/sys/process/r9.rs:448-455 — "// Everything but the streams and the report goes ... for fd in 3..MAX_FDS { if fd != self.status { let _ = raw::close(fd); } }"]`) and forks under `RFPROC|RFFDG|RFNAMEG|RFENVG|RFNOTEG|RFREND` (`[VERIFIED: …/sys/pal/r9/rt.rs:472-473 — "const PROCESS_FORK: usize = raw::RFPROC | raw::RFFDG | raw::RFNAMEG | raw::RFENVG | raw::RFNOTEG | raw::RFREND;"]`), so every child is in a note group of its own.
**How to avoid:** rc uses `std::os::r9::fork` (`RFPROC|RFFDG|RFREND`) + `CommandExt::exec`; only `clitest`-style programs may use `Command`.
**Warning signs:** a pipeline whose right side sees "bad fd"; `cat <{echo hi}` prints nothing; DEL leaves a child running.

### Pitfall 3 — `std::env` turns list values into one space-joined word
**What goes wrong:** `$path`, `$ifs`, `$prompt`, `$*(…)` and `fn#` round-trips break; `path=(. /bin)` reads back as `(. /bin)` in one element.
**Why:** the std's `/env` reader converts every embedded NUL to a space (`[VERIFIED: …/sys/env/r9.rs:93-109 — "if value.last() == Some(&0) { value.pop(); } for byte in &mut value { if *byte == 0 { *byte = b' '; } }"]`).
**How to avoid:** rc reads `/env` itself (`fs::read_dir` + `File::read_to_end`) and writes it itself (create + NUL-separated bytes); `Sys::env_*` is raw.
**Warning signs:** `$#path` is 1 after boot; `for(i in $path)` iterates once.

### Pitfall 4 — A buffered stdin eats the shell's input
**What goes wrong:** `. '#d/0'`, a nested `.` script, or a forked child reading the console sees end-of-file or skips bytes.
**Why:** r9's `stdin()` is an 8 KiB `BufReader` (`[VERIFIED: …/sys/stdio/r9.rs:68-73 — "pub const STDIN_BUF_SIZE: usize = 8 * 1024;"]`); a fill can read past the current command, and the bytes live in the parent's buffer while a second open of `#d/0` (a **dup sharing the same offset** — §`/fd/N` and `#d/0`) reads from the kernel's position past them.
**How to avoid:** rc reads its command fd with a small, exact reader (one rune per `pread`, or a 1-byte-at-a-time buffer) on the raw fd; never `std::io::stdin()` in rc.
**Warning signs:** a script piped into rc loses its last commands; `. file` misbehaves only when stdin is a pipe.

### Pitfall 5 — Confusing `$status` with an exit code
**What goes wrong:** `rc` waits for a child, gets a message like `can't exec: file does not exist`, and treats it as a number; `truestatus` says true for `"1"`.
**Why:** r9 exit statuses are strings; the std's `ExitStatus` decodes a decimal message to a code but keeps the message for non-numeric text (`[VERIFIED: …/os/r9/mod.rs:398-411 — "The message the child exited with — `exits(2)`'s, as a program wrote it ... pub fn code(&self) -> Option<i32>"]`); rc's truth is "every byte is `0` or `|`" (`[VERIFIED: …/exec.c:1047-1055]`).
**How to avoid:** rc uses `WaitMsg::message()` as `$status`, never `code()`; a Rust tool that exits with `ExitCode::FAILURE` produces `"1"`, so a gate that pins a donor message must run the donor-faithful tool.
**Warning signs:** `if(echo hi)` takes the wrong branch; a failing tool's status prints `1` instead of its message.

### Pitfall 6 — Doing real work in a note handler
**What goes wrong:** deadlock, corrupted state, or a lost note.
**Why:** the handler runs on the interrupted thread's stack with `proc.notified` set; a lock the interrupted code held is held by nobody else in that thread's path (`[VERIFIED: x86_64/src/syscall.rs:2523-2544]`); a second note stays queued.
**How to avoid:** handler = atomics only; `dotrap` runs on the main loop. Never call `noted` from the handler (the seam answers).
**Warning signs:** DEL hangs; a panic in `note_taken` prints `r9std: note handler: noted refused`.

### Pitfall 7 — `/fd/N` is not a path in every name space
**What goes wrong:** `<{cmd}` prints a `/fd/N` name that the child cannot open.
**Why:** `/fd` is the boot namespace's bind of `#d` (`[VERIFIED: /Users/neilskinner/code/harvey/build/x86_64/root-tree/lib/namespace:20 — "bind #d /fd"]`); when rc's name space test (`rfork_self(RFNAMEG)`) or a clitest's private namespace omits it, the name resolves nowhere. The fd must also still be open in the child (a `Command` sweep would close it — Pitfall 2).
**How to avoid:** the gate namespace files bind `#d /fd`; a `clitest`/rc check that re-groups must rebind it or avoid `<{…}`.
**Warning signs:** `open /fd/3: does not exist`; `<{...}` works only at the top level.

### Pitfall 8 — Here documents need a writable `/tmp`, which the smoke images do not have
**What goes wrong:** `cat <<EOF` fails with `rc: can't create here document`.
**Why:** `heredoc()` names `/tmp/hereXXXX.XXXX` (`[VERIFIED: …/here.c:8, 23-41]`); `/tmp` in `chain`/`bootfs` is a bare `[[dir]]` of the read-only paqfs (`[VERIFIED: xtask/manifests/amd64/chain.toml:459-460 — "[[dir]] path = \"/tmp\""]`), and the chain comment records `ramfs` as the only writable venue (`[VERIFIED: xtask/manifests/amd64/chain.toml:327-335]`); the smoke gates do not mount it.
**How to avoid:** test here docs where `ramfs` is on `/tmp` (std/suite/swap gates), or have the plan record here docs as implemented-but-live-exercised-elsewhere. Do **not** "fix" it by writing to `/env` or the root.
**Warning signs:** only `<<` fails; every other redirect works.

### Pitfall 9 — Glob marks, bytes and runes
**What goes wrong:** a pattern matches nothing, or a filename with a `\001` byte matches everything.
**Why:** the donor encodes glob metacharacters as `GLOB` (`\001`) *inside the word bytes* (`[VERIFIED: …/rc.h:115-123]`); matching is rune-wise (`equtf`/`chartorune`), sorting is byte-wise `strcmp` (`[VERIFIED: …/glob.c:22-39, 118-128, 147-208]`); `.`/`..` are only matched by a leading `.`.
**How to avoid:** model a word as `Vec<u8>` + a parallel "glob mark" representation (or an enum segment); reproduce `deglob` and `globsort`; never sort with locale/case rules.
**Warning signs:** a literal `*` file name matches; ordering differs from the donor.

### Pitfall 10 — UTF-8 assumptions in arguments and file names
**What goes wrong:** `cat`/`ls` panic on a non-UTF-8 name; `bind`/`mount` mangle a spec.
**Why:** `std::env::args()` panics on invalid Unicode; `r9_cmdlib::ArgParser` takes `&[String]`; `os::r9::mount` takes `&str`.
**How to avoid:** `args_os()`, `OsStr`/`OsString` through the core, `impl AsRef<[u8]>` for `aname`, and byte-level quoting.
**Warning signs:** a panic whose message names `env::args`; a file named with a Latin-1 byte disappears from a listing.

### Pitfall 11 — `rfork m` is refused, and must be reported as such
**What goes wrong:** `rc`'s `rfork` builtin claims success, or the process dies in the kernel.
**Why:** `RFNOMNT` is defined but not in the supported mask (`[VERIFIED: port/src/rfork.rs:9-12 — "`RFNOMNT` is defined by Harvey but is not implemented by r9; it and `RFNOLEGACY` are in neither arch's `RFORK_SUPPORTED` mask, so rfork rejects them with \"rfork: unsupported flags\""]`; mask `0xc3c7f`).
**How to avoid:** the builtin maps `m` to the bit and calls `rfork_self`; on `Err`, print the donor's `"rc: %s failed"` and set `"rfork failed"`. D-05 already records this limit.
**Warning signs:** a status of `""` for `rfork m`.

### Pitfall 12 — There is no `fauth` syscall
**What goes wrong:** `mount` without `-n` dies in the kernel's unimplemented dispatch.
**Why:** `FAUTH` is number 10 and `DISPATCH[10] = None` (`[VERIFIED: x86_64/src/syscall.rs:138-152]`); the kernel's mount refuses an afd with its own words (`[VERIFIED: x86_64/src/syscall.rs:879-881]`).
**How to avoid:** D-08's recorded refusal; never call syscall 10. The live check asserts the refusal text and that `-k` was accepted.
**Warning signs:** a "loud unimplemented" line at the first `mount /srv/...`.

### Pitfall 13 — Exec argument bounds and status truncation
**What goes wrong:** a long command line fails; a long status is cut.
**Why:** the kernel stages argv into the initial stack, bounded by `EXEC_ARGS_BYTES = 63 * 4096` (258,048 bytes), and refuses with `exec: args overflow the initial stack` (`[VERIFIED: x86_64/src/exec.rs:58-66]`, `[VERIFIED: x86_64/src/syscall.rs:348-352]`); `exits` truncates to `ERRMAX-1 = 127` bytes (`[VERIFIED: …/raw.rs:483-486]`).
**How to avoid:** rc's `exec` propagates the kernel's message; tests avoid 250 KiB command lines; statuses are compared as prefixes where the donor would truncate.
**Warning signs:** `can't exec: exec: args overflow the initial stack`; a status cut mid-word.

### Pitfall 14 — Forking a process with threads
**What goes wrong:** the child hangs on the allocator or a lock.
**Why:** `std::os::r9::fork`'s safety contract: another thread's lock is held by nobody in the copy (`[VERIFIED: …/os/r9/mod.rs:369-381]`); `fork_under` calls `alloc::left_the_parent()` before the child runs (`[VERIFIED: …/sys/pal/r9/rt.rs:579-600]`).
**How to avoid:** rc owns no `std::thread`; any test that forks does it before spawning threads (the `srvtest` doc says exactly that: `[VERIFIED: sys/src/libstd_r9/examples/srvtest/src/main.rs:16-18 — "First of all the leg, the fork — `fork` is safe while this process has the one thread"]`).
**Warning signs:** a child that never returns; a hang at the first allocation after fork.

### Pitfall 15 — `ls` details that are not Unix
**What goes wrong:** a gate expects `nlink`, `ctime`, `rdev`, symlink arrows, or a `type` character.
**Why:** stat(5) has none of those; r9's devroot writes `type = 0` and `muid = uid`; the donor prints `%C` of the type word, so the field is a NUL byte on devroot files (`[VERIFIED: port/src/devroot.rs:283-296]`).
**How to avoid:** implement exactly the donor's fields; anchor gate checks on the permission string and the name, not on the type field.
**Warning signs:** an expect regex with a `\x00` or a byte-count mismatch in `ls -l`.

### Pitfall 16 — The donor's own documented footgun
**What goes wrong:** `cat a b >a` truncates `a` before reading it.
**Why:** the donor's man page says so (`[VERIFIED: /Users/neilskinner/code/harvey/sys/man/1/cat:81-86 — "Beware of cat a b >a ..."]`).
**How to avoid:** reproduce the behaviour (it is the redirection's doing, not cat's); never "fix" it in cat.

### Pitfall 17 — Mixing `Command` and `os::r9::wait`
**What goes wrong:** rc's `wait` returns a status for a child it did not fork, or none for one it did.
**Why:** `await` is any-child, but a `Command`'s child is forked and awaited by the std's waiter thread (`[VERIFIED: …/os/r9/mod.rs:418-423 — "A child is awaited once, by the process that forked it. A thread is `RFNOWAIT` ... a `Command`'s child is forked and awaited by the thread the std starts for it."]`).
**How to avoid:** rc forks all its own children; `clitest` may mix only if it never calls `wait()`.

## Code Examples

Verified patterns from this repository and the donor.

### `MetadataExt` accessors over the retained stat record

```rust
// sys/src/libstd_r9/overlay/files/std/src/os/r9/fs.rs (new)
use crate::ffi::OsStr;
use crate::sys::AsInner;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Qid { pub path: u64, pub vers: u32, pub typ: u8 }

pub trait MetadataExt {
    fn dev(&self) -> u32;
    fn qid(&self) -> Qid;
    fn mode(&self) -> u32;
    fn length(&self) -> u64;
    fn atime(&self) -> u32;
    fn mtime(&self) -> u32;
    fn type_(&self) -> u16;
    fn uid(&self) -> &OsStr;
    fn gid(&self) -> &OsStr;
    fn muid(&self) -> &OsStr;
}

impl MetadataExt for crate::fs::Metadata {
    fn dev(&self) -> u32 { self.as_inner().dev() }           // u32 at fixed offset 4
    fn qid(&self) -> Qid { self.as_inner().qid() }           // 8/9/13
    fn mode(&self) -> u32 { self.as_inner().perm().mode() }  // offset 21
    fn length(&self) -> u64 { self.as_inner().size() }       // offset 33
    fn atime(&self) -> u32 { self.as_inner().atime_secs() }  // offset 25
    fn mtime(&self) -> u32 { self.as_inner().mtime_secs() }  // offset 29
    fn type_(&self) -> u16 { self.as_inner().type_() }       // offset 2
    fn uid(&self) -> &OsStr { self.as_inner().uid() }
    fn gid(&self) -> &OsStr { self.as_inner().gid() }
    fn muid(&self) -> &OsStr { self.as_inner().muid() }
}
```

The `FileAttr` side keeps the tail; the offsets are the ones already verified in `sys/fs/r9.rs:55-65`.

### `os::r9::exit(&[u8])`

```rust
// sys/pal/r9/os.rs (new helper), called by os/r9/mod.rs
pub fn exit_with_message(message: &[u8]) -> ! {
    if end() {
        release();
    }
    raw::exits(message)
}
```
`end()`/`release()` are the existing private helpers (`[VERIFIED: …/sys/pal/r9/os.rs:143-144, 198-203]`); `raw::exits` truncates to `ERRMAX-1`.

### `CommandExt::exec` (no fd sweep)

```rust
// sys/process/r9.rs (new method on Command)
pub fn exec(&mut self) -> io::Error {
    let side = match self.child_side() { Ok(s) => s, Err(e) => return e };
    // Apply stdio/cwd/env exactly as spawn does, but never close fds >= 3:
    // rc's redirections and /fd/N names live there.
    if !side.image.exec() {
        return io::Error::last_os_error();
    }
    unreachable!("Exec::exec returned neither way")
}
```
`child_side()` is `[VERIFIED: …/sys/process/r9.rs:315-353]`; `Exec::exec` is `[VERIFIED: …/sys/pal/r9/rt.rs:515-517]`.

### The note seam's core

```rust
// sys/pal/r9/raw.rs — note_taken's new decision (sketch)
let ours = &bytes[..end] == WAKE_NOTE;
let action = if ours { NCONT } else {
    let h = USER_NOTE.load(Ordering::Acquire);
    if h == 0 { NDFLT } else {
        // SAFETY: only on_note stores, and only a fn pointer.
        let f: fn(&[u8]) -> Action = unsafe { core::mem::transmute(h) };
        match f(&bytes[..end]) { Action::Continue => NCONT, Action::Default => NDFLT }
    }
};
if noted(action) != 0 { exits(b"r9std: note handler: noted refused"); }
```

### rc's fork child (the shell side)

```rust
// rc/src/main.rs — Sys::fork
unsafe {
    std::os::r9::fork(move || {
        apply_redirs(&redirs);                 // dup/close, no allocation
        if async_child { let _ = std::os::r9::rfork_self(Rfork::RFNOTEG); }
        match child {
            Child::Exec(argv) => {
                let err = std::process::Command::new(os(&argv[0]))
                    .args(argv[1..].iter().map(os)).exec();
                // exec failed: print "<name>: <errstr>" and exit with the donor's status
                let _ = write(2, format!("{name}: {err}\n").as_bytes());
                std::os::r9::exit(b"can't exec: " + err.to_string().as_bytes());
            }
            Child::Run(ast) => run_ast(&ast),   // never returns; exits with $status
        }
    })
}
```
The `unsafe` block's justification is the `fork` contract above; the child touches no lock (rc is single-threaded) and no parent heap beyond plain values built before the fork.

### Raw `/env` (the only correct read for lists)

```rust
fn env_raw() -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir("/env")? {
        let e = e?;
        let name = e.file_name().into_encoded_bytes();
        if name.starts_with(b"fn#") { continue; }
        let mut bytes = Vec::new();
        std::fs::File::open(e.path())?.read_to_end(&mut bytes)?;
        if bytes.last() == Some(&0) { bytes.pop(); }
        out.push((name, bytes));   // NULs preserved as separators
    }
    Ok(out)
}
```

### A swap entry (the exact shape)

```toml
# xtask/manifests/arm64/bootfs.toml — e.g. bind (replaces an existing Harvey file)
[[file]]
path = "/arm64/bin/bind"
source = "rust"
from = "target/std/aarch64/bind.elf"
replaces = "arm64/bin/bind"
mode = "0755"

# xtask/manifests/arm64/bootfs.toml — e.g. mount (a NEW member: the tree has no arm64 mount)
[[file]]
path = "/arm64/bin/mount"
source = "rust"
from = "target/std/aarch64/mount.elf"
```

### The oracle harness shape (D-10)

```rust
#[test]
fn tokenizes_like_plan9port_rc() {
    // A table of (script, expected stdout, expected status) run through the
    // core's parser/expander with a mock Sys.  plan9port's rc was used to
    // derive the table (its $status is a Unix code, so status rows are the
    // donor's strings, checked by hand).
}
```

## State of the Art

| Old Approach | Current Approach | When Changed | Impact |
|--------------|------------------|--------------|--------|
| C tools built by Harvey's 6c/6l | Rust ELF64 built by `cargo xtask std`/`image` | Phase 9 (2026-11/12) | Each swap is a manifest edit, not a build-system edit. |
| `yacc` + bytecode VM (`syn.y`/`code.c`) | hand-written lexer + recursive descent + AST (D-04) | this phase | The grammar is still `syn.y`; the VM is not ported. |
| `Dir`/`dirstat` from libc | `std::fs` + `MetadataExt` over the stat(5) record | this phase | `ls -l` needs the tail (`uid`/`gid`/`muid`), not just the fixed 41 bytes. |
| `rfork(RFPROC|RFFDG|RFNOTEG)` for async | `os::r9::fork` + `rfork_self(RFNOTEG)` | this phase | Same atomic end state, one extra syscall; safe because the child is single-threaded. |
| `/env` through `getenv` (C) | raw `/env` files in Rust | this phase | Required for list fidelity; `std::env` is unsuitable. |
| real Plan 9 `ls -l` type character | r9 devroot writes 0 | kernel's choice | The field renders as NUL; gates must not depend on it. |

**Deprecated/outdated:**
- Harvey's `rc/test` suite: **not present** in the checkout; do not plan against it.
- plan9port's `ls -T`: unsupported (`usage: ls [-dlmnpqrstuFQ]`), so it cannot oracle the `-T` field.
- `fauth`/`auth_proxy`: no kernel support; a recorded refusal.

## Security Domain

`workflow.security_enforcement` is absent from `.planning/config.json`, so it is enabled by default. This phase has no network service, no authentication and no cryptography of its own; its security-relevant surface is the name space, descriptor handling, and the parser.

### Applicable ASVS Categories

| ASVS Category | Applies | Standard Control |
|---------------|---------|-----------------|
| V2 Authentication | no | `mount`'s auth path is a recorded refusal; no credentials are touched. |
| V3 Session Management | no | — |
| V4 Access Control | **yes** | `bind`/`mount` mutate the caller's name space; the tools pass the user's flags to the kernel and add no privilege of their own. The kernel's `MMASK`/`MORDER` and `mount`'s afd refusal are the enforcement. `rc`'s `rfork` builtin passes only the five supported letters; unknown letters are a usage error. |
| V5 Input Validation | **yes** | Option parsing (`ArgParser`), NUL checks in every name (`sys::pal::named`), bounds-checked stat(5) decode (`record()`: length/prefix/name checks — `[VERIFIED: …/sys/fs/r9.rs:146-162]`), rc's token/parse bounds, fd numbers from `>[n=m]` validated by the kernel (table of 32). |
| V6 Cryptography | no | No keys, no `fauth`, no `-k` use. |

### Known Threat Patterns for this stack

| Pattern | STRIDE | Standard Mitigation |
|---------|--------|---------------------|
| Unbounded shell recursion / huge token → stack or memory exhaustion | Denial of Service | Bound parse depth (the donor's `YYMAXDEPTH 500` is the reference — `[VERIFIED: …/rc.h:36 — "#define YYMAXDEPTH 500"]`) and bound/grow token buffers (donor `NTOK 8192` — `[VERIFIED: …/rc.h:75-77]`); fail with rc's own error, not an abort. |
| NUL in a path/argument truncating a kernel name | Tampering | Every path goes through `named()` → `run_path_with_cstr` (`[VERIFIED: …/sys/pal/r9/mod.rs:127-129 — "pub(crate) fn named<T>(path: &Path, f: &dyn Fn(&[u8]) -> io::Result<T>) -> io::Result<T> { crate::sys::helpers::run_path_with_cstr(path, &|name| f(name.to_bytes_with_nul())) }"]`), whose NUL refusal is `"file name contained an unexpected NUL byte"` (`[CITED: (toolchain rust-src 1.95.0) library/std/src/sys/helpers/small_c_string.rs:14]`); `Exec::new` refuses a NUL in argv. |
| Descriptor confusion (`>[3=1]`, `/fd/N`) leaking or closing another stream | Tampering | The kernel's 32-slot table and `dup`/`close` are the authority; rc restores `startredir` after each command (the donor's `turfredir`); tests assert no fd leak across a pipeline. |
| Malformed 9P reply from the test server | Tampering | `r9-9p`'s codec is bounds-checked and pinned against the donor (Phase 9); `devmnt` re-checks the stat prefix (`[VERIFIED: port/src/devmnt.rs:1642-1665]`). |
| Here-doc temp file readable by others | Information Disclosure | The donor creates 0666 in `/tmp` (no umask on Plan 9); faithful is 0666. If the plan prefers 0600 it must record the deviation. The temp is unlinked at execution (`Xdelhere`). |
| A note handler that ignores fatal notes | Elevation of Privilege | rc answers `NDFLT` for notes it does not target (the donor's `notifyf`), and the seam's `Default` ends the process with the note. |

## Validation Architecture

`workflow.nyquist_validation` is absent from `.planning/config.json` → treated as enabled.

### Test Framework

| Property | Value |
|----------|-------|
| Framework | Rust libtest, host (`cargo test --lib`) for cores; libtest in the guest (`stdsuite`) for the std; expect + QEMU for live gates |
| Config file | none — each example is a `[workspace]` with a `Cargo.toml`; `xtask/src/testuser.rs` enumerates the cores |
| Quick run command | `nix develop -c cargo test --lib --manifest-path sys/src/libstd_r9/examples/<tool>/Cargo.toml` (or `cargo xtask test-user`) |
| Full suite command | `nix develop -c cargo xtask test` (runs the kernel/port suites, `test-9p`, `test-user`, and `cargo test -p xtask` — whose `overlay_lints` test reads the overlay) |

### Phase Requirements → Test Map

| Req ID | Behavior | Test Type | Automated Command | File Exists? |
|--------|----------|-----------|-------------------|--------------|
| CLI-01 | rc parses/expands exactly (oracle table) | unit | `cargo test --lib --manifest-path sys/src/libstd_r9/examples/rc/Cargo.toml` | ❌ Wave 0 |
| CLI-01 | rc runs rcmain, DEL, the fork sweep, cpurc | live | `nix run .#boot-r9-smoke`; `env R9_ACCEL=tcg nix run .#boot-r9-smoke-x64` | ✅ gate exists; stages extended |
| CLI-02 | bind flags/refusals/`-q`/error wording | unit | `cargo test --lib --manifest-path …/bind/Cargo.toml` | ❌ Wave 0 |
| CLI-02 | bind/unmount live in a private namespace | live | `clitest` stage in both smoke gates | ❌ Wave 0 (clitest) |
| CLI-03 | mount option/flag/refusal mapping | unit | `cargo test --lib --manifest-path …/mount/Cargo.toml` | ❌ Wave 0 |
| CLI-03 | `mount -n` a `r9-9p` server, read, unmount; auth refusal | live | `clitest` stage | ❌ Wave 0 |
| CLI-04 | cat copy, three messages, exit status | unit | `cargo test --lib --manifest-path …/cat/Cargo.toml` | ❌ Wave 0 |
| CLI-04 | cat a missing file's status | live | new smoke stage (`cat /no/such` + status marker) | ❌ Wave 0 (stage) |
| CLI-05 | echo `-n`, blank join, write-error status | unit | `cargo test --lib --manifest-path …/echo/Cargo.toml` | ❌ Wave 0 |
| CLI-05 | `echo -n` flushes | live | new smoke stage (`echo -n x; echo y` on one line) | ❌ Wave 0 (stage) |
| CLI-06 | ls flags, widths, times, quoting, sort | unit | `cargo test --lib --manifest-path …/ls/Cargo.toml` | ❌ Wave 0 |
| CLI-06 | `ls -l` field shape live | live | new smoke stage anchored on the mode string + name | ❌ Wave 0 (stage) |
| CLI-07 | each swap: path kept, bytes Rust, reference matches | host | `nix develop -c cargo xtask image --arch <a> --image <i> --compare-reference` | ✅ |
| CLI-07 | `suite.toml` regenerated | host | `cargo test -p xtask` (the suite.toml hold) | ✅ |
| all | cores listed / shells build | host | `cargo xtask test-user` | ✅ (list must be edited) |

### Sampling Rate

- **Per task commit:** the tool's own `cargo test --lib` (target < 50 ms; the leg's hard limit is 1 s).
- **Per wave merge:** `cargo xtask test` (host) and the aarch64 smoke gate.
- **Phase gate:** `boot-r9-smoke` green with all six swapped, plus `boot-r9-smoke-x64` green on CI/TCG or the owner's KVM host, plus `--compare-reference` green for every touched image on both arches.

### Wave 0 Gaps

- [ ] `sys/src/libstd_r9/examples/{cat,echo,ls,bind,mount,rc}/Cargo.toml` + `src/lib.rs` (with tests) + `src/main.rs` — six new workspaces.
- [ ] `sys/src/libstd_r9/examples/clitest/` — the multi-step bind/mount checks.
- [ ] `USER_CORES` / `USER_SHELLS` edits (`xtask/src/testuser.rs`).
- [ ] A `stdsuite` case (or `srvtest` addition) for `MetadataExt`, `os::r9::exit`, `CommandExt::exec`, `on_note`.
- [ ] New expect stages: `echo -n`, `cat` missing-file status, `ls -l` shape, bind, mount.
- [ ] `cargo xtask std-upstream-manifest` run after every chain/bootfs edit.
- [ ] A golden oracle table for rc (token/expansion/match cases from plan9port + hand-checked statuses).

## Assumptions Log

| # | Claim | Section | Risk if Wrong |
|---|-------|---------|---------------|
| A1 | Extending `FileAttr` (dropping `Copy`, keeping `Clone`) is acceptable inside D-03's "four surfaces" | §std seams 1 | A plan-checker or the owner treats it as scope creep; mitigation: call it out as the leading plan's fifth edit in the same diff. |
| A2 | `mount` without `-n` should refuse with the tool's own line rather than a `fauth` call | §Donor reference I; D-08 | If the owner wants the kernel's exact `"mount: auth fd unsupported this era (D-02)"` surfaced instead, only the message changes. |
| A3 | The swap set is every manifest staging the tool (11+3 for the four; 4+3 for bind; chain+bootfs for mount) | §Images | A narrower set leaves a Harvey copy in an image CLI-07 says must not list it; a broader set costs more gate runs. |
| A4 | `echo -n` (and any partial stdout) is lost without an explicit flush in the guest | §Pitfall 1 | Inferred from `LineWriter` + empty `cleanup()`; not yet measured in the guest. A live `echo -n` stage will settle it. |
| A5 | plan9port's rc is a sufficient oracle for tokenization/expansion/matching | §rc oracle | Its Unix `$status`/`finit`/`rfork` are not; status rows must be hand-derived. |
| A6 | x86_64 TCG on this host is viable for a one-off local run | §Venues | It may be very slow; CI is the authoritative venue and the branch records which ran. |
| A7 | `ls -l`'s `%C` type field rendering as NUL on devroot files is acceptable/faithful | §Donor reference I | A gate that reads the field would need to compare bytes; document it. |
| A8 | `/dev/wdir` may be a guarded no-op for `cd` | §Sys trait | Only affects interactive draw-terminal behaviour; not gated. |
| A9 | A parse-depth bound of 500 and a token bound of 8192 bytes are the right donor limits | §Security V5 | The donor's `YYMAXDEPTH`/`NTOK` are the references; a different bound is a recorded deviation. |
| A10 | `clitest` (a `rust` member using `r9-9p` + `os::r9`) can carry bind/mount live checks | §Gates | If not, the checks need more expect plumbing and a ramfs/9P venue. |
| A11 | "golden gate" for CLI-07 = the composed smoke gate on each arch + `--compare-reference` | §Images | The term is not defined in the repo beyond the roadmap sentence; the phase summary must name the gates it ran. |
| A12 | No `port/src` change is needed (D-11) | all | A live check (e.g. DEL's note group, union listing) could expose a defect; it becomes a recorded follow-up/red-first fix, not part of this phase. |
| A13 | The `mount`/`unmount` live leg can run with `mount` in the *parent's* namespace and `unmount` via the std | §Gates | If rc's namespace must stay untouched, `clitest` must rfork RFNAMEG and the check must rebind /fd. |

## Open Questions (RESOLVED)

1. **`FileAttr` shape.** Keep `Copy` by storing owners in a fixed-size inline buffer (truncating >N-byte names), or drop `Copy` for exactness? Recommendation: drop `Copy` — `Metadata` is `#[derive(Clone)]` only (`[CITED: (toolchain rust-src 1.95.0) library/std/src/fs.rs:199-200 — "#[derive(Clone)] pub struct Metadata(fs_imp::FileAttr);"]`), and nothing in `sys/fs/r9.rs` needs `Copy` beyond `DirEntry::metadata`'s `Ok(self.stat)`, which becomes `Ok(self.stat.clone())`. — RESOLVED: drop `Copy`, keep `Clone`, retain the owners (option A), 11-01.
2. **`mount`'s auth wording.** One line naming the limitation, or the kernel's exact refusal text? D-08 says "reports the kernel's refusal (auth descriptors are refused this era)" — the kernel's text is only reachable by passing an afd, which no `fauth` can produce. Recommendation: print the kernel's own string (`"mount: auth fd unsupported this era (D-02)"`) as the recorded reason, so the words are the kernel's, and accept `-k` silently. — RESOLVED: the tool prints the kernel's own `mount: auth fd unsupported this era (D-02)`; D-08 gains a dated note; `-k` parsed and never echoed, 11-06.
3. **Swap breadth.** All manifests (recommended for CLI-07's letter) vs only the gated images? The former is many mechanical edits with `--compare-reference` per image; the latter leaves `/amd64/bin/cat` in `churn`/`tier`/`services`, which contradicts "the fallback manifest no longer lists the six tools". — RESOLVED: every manifest that stages the tool, plus the chain/bootfs/cpu new members, 11-02…11-06 and 11-12.
4. **`unmount` as a seventh tool.** It is not staged and not in CLI-01..07. Recommendation: no; `clitest` + `os::r9::unmount` covers D-07's check. — RESOLVED: no seventh tool; `clitest` + `os::r9::unmount` carries it, 11-05.
5. **`clitest`'s home and visibility.** A `rust` member on both chain and bootfs (so both gates can use it) or an `stdsuite` test (x86_64-only)? Recommendation: a member on both, small and self-checking. — RESOLVED: a `rust` member on chain and bootfs, not an stdsuite test, 11-05/11-06.
6. **Here-document venue.** Add `ramfs` to the smoke gates' startup, or test `<<` only in the std/suite gates? Recommendation: implement in the core with unit pins; run it live in the suite gate where `/tmp` is already a ramfs. — RESOLVED: core pins in 11-09; the live `<<` leg is the suite gate's ramfs stage, 11-12.
7. **Success criterion 1's "boots to rio".** No gated image stages `rio`; the phase can prove the `% ` prompt on rc and the six tools, not a rio session (that is Phase 12's `USER-02`). The phase summary should record the proxy. — RESOLVED: the golden gate `cargo xtask gate` proves a rio session with the six Rust tools (rio itself is Harvey until Phase 12's USER-02); no prompt proxy, 11-12/11-13.
8. **`rc` parser limits.** `YYMAXDEPTH 500` / `NTOK 8192` are the donor's; confirm they are the port's, and decide whether a token grows or errors. — RESOLVED: `YYMAXDEPTH 500` and `NTOK 8192` are the port's, both as errors, 11-07/11-08.
9. **`$0` and `/dev/wdir`.** Implement both (cheap, faithful) or record them as no-ops? They are not exercised by any staged script. — RESOLVED: `$0` implemented by `.`; `/dev/wdir` written only when the file opens (the donor's guard), a recorded no-op on r9, 11-11.
10. **`-v`/`-V`/`-r` fidelity.** `-r` prints the donor's opcode trace (`pfnc`), which an AST interpreter cannot reproduce byte-for-byte. Recommendation: `-r` prints an AST/step trace and the phase records the deviation (D-05 does not list `-r` among the required flags — it lists `-V`, not `-r`). — RESOLVED: `-r` prints an AST/step trace and the deviation is recorded; `-v`/`-V` feed the lexer's echo hook, 11-11.

## Sources

### Primary (HIGH confidence)
- Repo (read this session): `sys/src/libstd_r9/overlay/files/std/src/{os/r9/{mod,fs}.rs, sys/fs/r9.rs, sys/process/r9.rs, sys/pal/r9/{raw,rt,os,futex,mod}.rs, sys/env/r9.rs, sys/stdio/r9.rs, sys/io/is_terminal/r9.rs}`; `sys/src/libstd_r9/examples/{wc,cmdlib,srvtest,r9-9p}`; `xtask/src/{image,std_build,testuser,overlay_lints,std_upstream,main}.rs`; `xtask/manifests/{amd64/*,arm64/*}`; `nix/gates/{smoke-r9.sh,smoke-r9-x64.sh}`; `gates/{aarch64,x86_64}/*.expect`; `flake.nix`; `.github/workflows/gates.yml`; `port/src/{rfork,dat,devroot,devmnt,devcons,fdgrp,namec}.rs`; `x86_64/src/{syscall,exec,proc}.rs`; `aarch64/src/syscall.rs`.
- Harvey (read-only checkout `/Users/neilskinner/code/harvey`): `sys/src/cmd/{cat,echo,ls,bind,mount,unmount}.c`; `sys/src/cmd/rc/*` (all files listed above); `rc/lib/rcmain`; `sys/man/1/{cat,echo,ls,bind,rc}`; `sys/include/{libc.h,fcall.h,9p.h}`; `sys/src/libc/{9sys/{dirmodefmt,sysfatal}.c,port/needsrcquote.c,fmt/fmtquote.c}`; `sys/src/libauth/newns.c`; `build/{x86_64,aarch64}/root-tree/{lib/namespace,rc/bin/cpurc,usr/glenda/lib/profile}`; `sys/src/cmd/init.c`.
- Toolchain rust-src 1.95.0-nightly-2026-01-30 (nix store): `library/std/src/{fs.rs,io/stdio.rs,os/unix/{fs,process}.rs,sys/process/unix/unix.rs}`.
- plan9port 0-unstable-2025-11-10 (nix store): `plan9/bin/rc` run as the oracle; `plan9/src/cmd/rc/{plan9ish.c,getflags.c}` read for deltas.

### Secondary (MEDIUM confidence)
- Tool-chain behaviour inferred from code (e.g. `echo -n` loss) — flagged in the Assumptions Log and to be settled by a live stage.

### Tertiary (LOW confidence)
- The exact `mount` auth-refusal wording the owner will prefer (A2) — a decision, not a fact.

## Metadata

**Confidence breakdown:**
- Standard stack / build / image mechanics: HIGH — every path and behaviour read in the repo and exercised by the gates as documented.
- Five small donors: HIGH — the full C sources and man pages were read; option/format/error/status tables are verbatim.
- `rc` language: HIGH for the grammar and donor semantics (full source read); MEDIUM for live behaviour (the port is a rewrite and the gate coverage of the language is partial — rcmain + cpurc + the smoke dictations).
- std seams: HIGH for the anchors and the failure modes; MEDIUM on the chosen signatures (design decisions, flagged as such).

**Research date:** 2026-12-11
**Valid until:** 2027-01-10 (30 days; stable repo, but the Phase 9 std and manifest sets move with other phases).

---

*Phase: 11-Stage P2 - Track P Base CLI*
*Research written: 2026-12-11*

