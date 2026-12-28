# Native self-hosting: compilers on r9 and reproducible r9/r9c builds

> **Status:** Complete native aarch64 self-hosting milestone; symmetric x86_64 live evidence remains venue-limited.
> **Planning:** 2026-12-12 to 2026-12-18; execution 2026-12-12 to 2026-12-20.
> **Milestone boundary:** SELF-01 through SELF-06 all complete in the current requirements ledger.
> **Verified against:** `dcd18d04`, `2eb5ecfc`, and the current requirements ledger, which supersedes the stale roadmap's pending SELF rows.

## Driving plan and event boundary

The self-hosting preparation roadmap split the work into compiler readiness, native `rust-lld`, fast `cg_clif` rustc with out-of-process proc macros, full LLVM/Clang, an offline build driver, and two final proofs: r9 builds r9, and Stage-1 rustc builds Stage-2 with both compilers producing identical `rhello` binaries. Harvey retirement was deliberately independent: the carried C bootstrap could retire without waiting for native compilers.

The older `.planning/ROADMAP.md` still says SELF-01/02/04/06 remain. The later, event-specific requirements update at `dcd18d04` marks all six complete and is the stronger evidence for this event.

## Execution and actual outcome

- Vendored APEX (`36370f26`) and its live gate (`39b8adf1`), and kept Harvey's `6c`/`6a`/`6l` plus classic APE as carried bootstrap (`600d6d0c`, `e96f4be2`).
- Raised compiler-grade exec/process readiness and added whole-file metadata reads instead of a new mapping syscall. Built native `rust-lld` on aarch64 and added x86_64 ELF parity and q35 venue gates (`2a8e45e3`, `48e3895b`, `91836568`).
- Built native `rustc` with Cranelift and static pipe proc-macro servers (`3e36b392`, `c084e0fc`, `f3193699`), plus the offline `r9-build` workspace gate (`a023b1c3`, `ea93dbba`).
- Built native Clang/Clang++ and LLVM libraries (`dcdeaea7`, `4fa01487`), passing the C11 and C++17 STL gate twice (`5c392841`). Added dual-backend `rustc_codegen_llvm` and a live `-O3` gate twice (`e3ae1718`, `b0c6832b`).
- On a persistent Fossil+Venti image, r9 compiled its own kernel and userland and booted the result to rio. `r9-builds-r9-a64.sh` passed twice with all boot1/boot2 and rio checks (`01035c23`, `2d9ca340`).
- Stage-1 rustc built Stage-2 on r9. `rustc-bootstrap-a64.sh` passed twice, producing a 326,988,944-byte Stage-2 ELF and checking the kernel plus identical SHA-1 hashes of the `rhello` binaries produced by Stage-1 and Stage-2 (`2eb5ecfc`). The compiler executables themselves are not claimed to be byte-identical. Kernel fixes `291b682a`, `a49fdbba`, `c84a76ce`, `76da8863`, and `e6d301e8` closed prerequisites exposed by the full build.

The requirements ledger records x86_64 gates as 7/7 ELF checks plus `GATE-VENUE not-linux`. That is parity evidence, not a claim that the complete native build/bootstrap sequence ran live on x86_64.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Cross-build scripts, package indexes, ELF checks, license audit, and toolchain preparation | Host cross-build is not native execution. |
| QEMU aarch64 | Native rustc/lld/Clang, proc macros, r9-build, r9-builds-r9 twice, and rustc bootstrap twice | These are emulated-guest results, not physical board results. |
| QEMU x86_64 | ELF/parity and q35 venue gates; 7/7 ELF checks | No complete symmetric native rebuild/bootstrap run is recorded; some live gates remain `GATE-VENUE`. |
| Minimega | None | Self-hosting was not a cluster experiment. |
| Physical | None | No on-board compiler or power/performance measurement. |
| Integration | `dcd18d04` closes SELF-01..06 | The stale roadmap and older prep document must not override this dated completion evidence. |

The final sequence included real deviations: vendor-tree invalidation, boot2 stdio marker collision, Stage-2 link/cargo cleanup, attached-segment capacity, and using Stage-2 to build kernel std. They were fixed in the named commits rather than bypassed by weakening the gate.

## Deferrals and superseding decisions

- x86_64 still needs the appropriate Linux venue for every symmetric live gate. Do not turn the aarch64 completion into a claim of uniform two-architecture proof.
- The original `a.out` conversion requirement was superseded by direct static ELF64 loading; nothing wraps `rust-lld` output.
- APEX and classic APE remain separate C runtimes and are never mixed in one binary. Harvey's C compilers were not rewritten in Rust.
- The prep roadmap's remaining-work language is historical. Current requirements are the authoritative completion record for this event.

## Current documentation

- [Self-hosting plan and status](../../development/self-hosting.md)
- [Native Rust standard library](../../architecture/native-std.md)
- [Packages, installation, and recovery](../../configuration/packages-and-installation.md)
- [Harvey supply](../../harvey-supply.md)
- [Current status and roadmap](../../reference/status-and-roadmap.md)

## Original records

- [Current SELF-01..06 completion ledger](../../../.planning/REQUIREMENTS.md)
- [SELF-06 completion commit `dcd18d04`](https://github.com/requaos/r9/commit/dcd18d04fb96179adcebc0a22b782f933001e640)
- [Self-hosting preparation roadmap](../../selfhost-prep-roadmap.md)
- [Harvey supply and bootstrap boundary](../../harvey-supply.md)
- [Native rebuild gate source](../../../gates/selfhost/r9-builds-r9-a64.sh)
- [Stage-1/Stage-2 bootstrap gate source](../../../gates/selfhost/rustc-bootstrap-a64.sh)
- [Stale roadmap retained for chronology, not current status](../../../.planning/ROADMAP.md)
