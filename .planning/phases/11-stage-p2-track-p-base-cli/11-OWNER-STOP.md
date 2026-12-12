# Phase 11 — Owner Stop: the base CLI

**Branch:** `plan-11-base-cli` (unpushed, no upstream) · **tip:** the branch tip at this stop (`git log -1`) — the landing merge `430daf55` plus the records commits · **phase base:** `b50e76b3` (rebased; original research base `b7c8f0e9`)
**Nothing is merged to `main`, nothing is pushed, and no plan after this one has started.**

**Rebased onto `main` `b50e76b3`, then merged current `main` `d376dfbf` into the branch (`430daf55`) on 2026-12-12** at the owner's word. The original phase base was `b7c8f0e9`; the four large planning docs kept main's versions during the replay and the Phase 11 records were restored, then carried through the merge. The diff below is against `d376dfbf`.

The phase's work is one diff (`11-PHASE-DIFF.patch`, `git diff --binary d376dfbf..HEAD` — 151 files, exactly one kernel-side path: the owner-approved `port/src/devmnt.rs`), one summary (`11-PHASE-SUMMARY.md`) and this sheet. `main` was not written by this phase; its current tip `d376dfbf` (Phase 12's landed waves) is a parent of the branch through the merge commit `430daf55`, so a fast-forward is possible; if main has moved again, landing needs the procedure you name.

---

## 1. The requirements — one row each, with evidence

| Req | What it says | Plans | The gate line | Venue |
|---|---|---|---|---|
| **CLI-01** | `rc` is Rust and runs Harvey's boot/rc scripts unmodified | `11-07`…`11-12` | live: `rc-cflag`, `rc-prompt-count`, `rc-whatis-sigexit` (`sigexit: not found`), 640-fork sweep, `init: starting /bin/rc` (exit-restart), `prompt=('% ' '<tab>')`; suite: `/bin/rc /tmp/heretest.rc` here-doc leg, status 0; host: `cargo test --lib` 264 | aarch64 here (smoke ×2, suite, here-doc leg); golden's `--serial-check 'whatis sigexit=sigexit: not found'` **pending at landing** (owner's Linux host) |
| **CLI-02** | `bind` is Rust with Harvey namespace semantics | `11-05` | `clitest: ok bind-*` (9 checks) in `clitest: PASS 16 checks`; `r9-replaced: …/bind` in net, services, auth, cpu, bootfs; `r9-built` in chain | aarch64 here (smoke ×2); x86_64 `pending at landing` |
| **CLI-03** | `mount` is Rust with Harvey semantics | `11-06` | `clitest: ok mount-noauth`, read through `/mnt`, `mount-unmount-name`, remount, `mount-auth-refusal`, `mount-k-accepted`, `mount-q`, `mount-usage`, `mount-C` (7 checks); `r9-built: …/mount` in chain, cpu, bootfs; `clitest: PASS 16 checks` | aarch64 here (smoke ×2); `ls -l /bin/mount` = `-rwxr-xr-x` is the golden's serial check, **pending at landing** |
| **CLI-04** | `cat` is Rust | `11-02` | `cat-missing-file` + `cat-missing-status` on the wire; `r9-replaced: …/cat` in all seven reference images + bootfs; 10 host tests | aarch64 here (smoke ×2); x86_64 `pending at landing` |
| **CLI-05** | `echo` is Rust | `11-03`, `11-03a` | `echo-n-flush` on the wire; the 640-fork sweep completes (11-03a's devmnt tag fix removed the 433–435-exec wedge); 11 host tests | aarch64 here (smoke ×2, sweep twice under 11-03a); x86_64 `pending at landing` |
| **CLI-06** | `ls` is Rust | `11-04` | `ls-long-mode` (`-rwxr-xr-x`), `ls-long-name` on the wire; `r9-replaced: …/ls` in all seven reference images + bootfs; 35 host tests | aarch64 here (smoke ×2); x86_64 `pending at landing` |
| **CLI-07** | Removed from the fallback manifest in the same commit, golden green at every such commit (HARN-04) | every swap (`11-02`…`11-06`, `11-12`), audit `11-13` | **70 tool entries, every one `source = "rust"`** (cat/echo/ls/rc 14 each, bind 9, mount 5), zero Harvey entry at those paths; each swap's own commit carries its manifests and its `--compare-reference` proof; `11-PHASE-SUMMARY.md` has every line | manifest audit + references here; the per-swap golden gate is **proven** — the owner's Linux host ran `cargo xtask gate --arch x86-64` and printed `GATE PASS quick x86_64 run=5339-1797089626` (2026-12-13); this Mac refuses with `GATE-VENUE not-linux`, and a `% ` prompt is never a substitute |

`REQUIREMENTS.md` carries all seven ticked with these evidence paths; the traceability table says Complete.

## 2. The six tools and their crates

| tool | crate | host pins | staged as |
|---|---|---|---|
| `cat` | `sys/src/libstd_r9/examples/cat/` | 10 | Rust in 14 manifests |
| `echo` | `…/echo/` | 11 | Rust in 14 |
| `ls` | `…/ls/` | 35 (cmdlib twins from 11-07) | Rust in 14 |
| `bind` | `…/bind/` | 13 | Rust in 9 (chain's is a new member) |
| `mount` | `…/mount/` | 18 | Rust in 5 (chain, cpu, bootfs, and both suites are new members) |
| `rc` | `…/rc/` (own workspace; `cmdlib`) | 264 | Rust in 14; `/rc/lib/rcmain` stays Harvey-staged, unmodified |
| `clitest` | `…/clitest/` | 16 live checks | chain + bootfs (+ suites) |

The four std seams (plus the byte `aname`), `11-01`: `std::os::r9::fs::MetadataExt`/`Qid` over a `FileAttr` that keeps the stat record's owners; `std::os::r9::exit(&[u8])`; `std::os::r9::process::CommandExt::exec`; `std::os::r9::note::on_note` (`NCONT`/`NDFLT`); `mount`'s `aname` as bytes.

The rc slices: `11-07` reader/tokens/lexer + cmdlib byte twins; `11-08` AST/printer/parser (38 grammar rows); `11-09` expansion/glob/here documents; `11-10` `Sys` trait/interpreter/r9 shell (79 oracle rows); `11-11` builtins, raw `/env`, startup, traps, `rcr` drop-in; `11-12` the swap, DEL, the `cpurc` ladder, the here leg and the tier sweep.

## 3. The inserted plans

- **`11-03a` — the devmnt client tag partition (owner-approved kernel exception, 2026-12-12).** `MntAlloc::alloc_tag` wrapped at `NOTAG-1`, so the 32,768th mount RPC issued `0x8000` (the first callback tag) and the RPC waited forever; the Rust `echo`'s image crossed it at 433–435 execs in the 640-fork sweep. The fix wraps at `CLIENT_TAG_MAX = 0x7FFF`. One file, `port/src/devmnt.rs`, shown as `11-KERNEL-TAG-DIFF.patch`; two host pins red first; the sweep green twice. **It is the only kernel-side path in the phase diff.**
- **`11-12a` — the stdsuite pin and the torn-result reader (xtask only).** `PINS[0]` is `Pin::tests(600, 0, 149, 0, 15, 0)` (11-01's twelve folded in) and `run_named` reads libtest's `test result:` line torn by the debug kernel's page-in lines in three wire shapes. `cargo test -p xtask` 200+1+…, `check` rc=0, and `boot-r9-std-suite-a64` **29 of 29 twice** (12:24:47Z, 12:35:39Z; this close's run 13:53Z is a third). No kernel, port or driver change.

## 4. Refusals and recorded deviations (by name)

- **Authenticated `mount`** — D-08's dated note: `mount: auth fd unsupported this era (D-02)`; `-k` is parsed and never echoed; no `fauth` is fabricated. CONTEXT.md Deferred Ideas.
- **`rfork m`** — `rc: rfork m: RFNOMNT is not implemented this era`, no syscall (11-11).
- **`-r`'s trace** — one `ast::print` line per executed statement, not the donor's opcode trace (the opcode stream cannot be reproduced byte for byte; `-r` is not in D-05's parity list).
- **`fn#`/`whatis` function source** — `ast::print` of the stored AST, not the parser's original text; `fn f {echo hi}` round-trips exactly.
- **The catch line** — the note seam's handler cannot write without a lock, so the donor's `mount: NOTE` line is not printed; the process still ends with the note as its status (11-06).
- **Here-document venue** — live only where a whole script is parsed (`.` and the suite gate's ramfs `/tmp`); the smoke images' `/tmp` is the read-only paqfs. In `-c`/`eval` text and on the interactive console `<<` still parses without a sink — the recorded remaining gap (11-12).
- **The note handler's Continue-vs-NDFLT** — it always answers `Continue` and records into a fixed atomic buffer; `dotrap` acts on the main loop (11-11).
- **11-10's notes** — `dup` is the kernel's `#d/N` device (no public dup2); an exec'd child's `argv[0]` is the resolved path; `x=y cmd` is permanent (11-08's AST).
- **11-12's live fixes**, recorded: the per-command `$prompt` reset, the `#d/N` dup access mode, the here sink and the unlink-at-frame-pop order — all in the Rust rc, no swap revert.
- **11-12's plan-text corrections**: `whatis sigexit` is `sigexit: not found` (rcmain's bodyless `fn` removes it — the golden check reads that); the reference lines print paths without a leading slash; `''` is one literal quote.

## 5. The golden gate and the venues

| leg | venue | state |
|---|---|---|
| aarch64 smoke ×2, std ×2 (06-02 shim), suite, swap ×2 | **this host** | **green**, commands and stages in `11-PHASE-SUMMARY.md` |
| x86_64 smoke, std-suite, tier1, services | CI `ubuntu-latest` or your Linux host | **pending at landing** (x86_64-linux-only apps; the cpurc ladder expected `PAIR-OK, ETHER-OK, KEYFS-OK, AUTHSRV-LISTEN, FACTOTUM-OK, LISTEN-17010, DONE`, zero `cpurc: FAIL`) |
| **the golden gate** `nix develop -c cargo xtask gate --arch x86-64` | **your Linux host alone** (KVM + drawterm + rio) | **PASS** — the owner's Linux host printed `GATE PASS quick x86_64 run=5339-1797089626` (2026-12-13). It assembles image:cpu with all six Rust tools, boots q35, reaches rio, and checked `--serial-check 'whatis sigexit=sigexit: not found'` and `--serial-check 'ls -l /bin/mount=-rwxr-xr-x'`. A `% ` prompt is not a substitute |

**Merged-tree re-run (2026-12-12, `main` `d376dfbf`, merge `430daf55`):** `cargo xtask check` rc=0, the xtask tests and `test-user` green; `boot-r9-smoke` ALL STAGES PASS; `boot-r9-std-a64` ALL STAGES PASS with the 06-02 QEMU shim (plain red only on the host-load timing test); `boot-r9-std-suite-a64` 29 of 29 with the here-document leg; `boot-r9-swap` ALL STAGES PASS after the gate expectations followed main's new `#c/swap` refusal (`swap: backing channel must be raw …`). The x86_64 and golden legs below remain pending.

**CLI-07's per-swap golden requirement is satisfied by the owner's Linux-host run: `GATE PASS quick x86_64 run=5339-1797089626` (2026-12-13).** Every swap commit recorded `pending at landing: golden`; this run is where the golden gate turns green for them, and the owner gave the landing word after it.

## 6. The branch

- `plan-11-base-cli` — 100 branch commits on the merged main (the rebase; the original research base was `b7c8f0e9`); **not pushed**, no upstream.
- The phase diff: `b50e76b3..HEAD`, 151 files, one `port/src/devmnt.rs`, no other `port/`, `x86_64/` or `aarch64/` path.
- `main` untouched by this phase; it is now `b50e76b3` (Phase 12's waves), `origin/main` = `ac8551df`; the branch is rebased onto it.
- Two pre-existing untracked files (`.planning/config.json`, `.planning/state.json`) are not this phase's; the phase directory is clean.

## 7. The landing

**Answered: land it.** The owner ran the golden gate on the Linux host (`GATE PASS quick x86_64 run=5339-1797089626`, 2026-12-13) and gave the word. The branch is merged with current `main` (`d376dfbf`) and all local gates are green on that tree; `main` is fast-forwarded to the branch tip, with **no push**.

The diff (`11-PHASE-DIFF.patch`), the summary (`11-PHASE-SUMMARY.md`) and this sheet are the whole of what you are being asked to accept; nothing merges or pushes before your word, and Phase 12's plans do not start from this session either.
