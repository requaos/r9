# Native Rust std, ELF64, and factotum

> **Status:** Complete historical feature event; later compiler/self-hosting work is separate.
> **Planning:** 2026-11-29; execution 2026-11-29 to 2026-12-10; ELF64 decision 2026-12-06, landed 2026-12-07.
> **Milestone boundary:** `libstd_r9` native standard library and kernel-support work complete; Rust factotum complete on both architectures.
> **Verified against:** the native-std owner review record, `fe96a74`, and the factotum execution summaries through `b126e144`.

## Driving plan and event boundary

The owner moved native Rust `std` ahead of distributed work so factotum could be its first real consumer. The goal was ordinary Rust `std` over Plan 9 primitives, not a POSIX shim or a second `no_std` userland. A later owner reversal on 2026-12-06 replaced the planned ELF-to-a.out conversion with direct static ELF64 loading.

## Execution and actual outcome

- Built the `sys/src/libstd_r9` overlay and two targets, with Plan 9 backends for files, IPv4/IPv6 networking, threads/sync, processes, time, environment, allocation, `std::os::fd`, `std::os::r9`, and the safe `r9-9p` library.
- Added kernel prerequisites: process-slot reuse, wall clock and `#c/bintime`, shared segments, IPv6 TCP/UDP, exec note reset, `RFSTACK`, `waitstop`, shared-FdGroup fixes, and a 1 ms q35 tick.
- Replaced conversion with a common image table and ELF64 reader. The kernel enforces static little-endian executables, W^X, segment limits, named refusals for `PT_INTERP`, `PT_DYNAMIC`, and `PT_TLS`, while retaining Plan 9 a.out compatibility.
- Deleted `elf2aout`, kept symbols without DWARF, and added `cargo xtask symbolize`. The `elftest` guest checks permissions and 25 malformed-image refusals on both architectures.
- Closed with 1,855 host passes, 355 x86_64 std stages, and 29/29 suite binaries on both x86_64 KVM/TCG and aarch64 HVF/TCG (`stdsuite` 137/0/15; architecture-specific upstream pin differences recorded).
- Wrote Rust factotum with donor-oracle-pinned crypto, protocols, keyring, RPC and 9P filesystem. x86_64 replacement landed `afdfa67` on 2026-12-08; aarch64 followed after enabling `#¤`, with 12/12 `factotumtest` checks twice on HVF and once on TCG.

The factotum oracles compared 140,920 crypto/wire cases and 22,094 protocol/RPC commands with zero differences. They also pinned donor quirks instead of “improving” them: pass-phase naming, attribute quoting, log truncation, and whole-line ctl reads. The aarch64 empty-cap failure was traced to the standard profile omitting `dev_cap`, not to the protocol implementation.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Native-std overlay lint 9/9, 1,855 tests, factotum donor oracles and mutation pins | Some upstream tests remained architecture-pinned failures by design; not every upstream behavior was declared portable. |
| QEMU x86_64 | 355 std stages and 29/29 suite binaries on KVM/TCG; factotum in live drawterm/cpu/auth/services/tier images | One earlier TCG suite run was unsteady before the q35 tick fix; it was recorded rather than hidden. |
| QEMU aarch64 | Std and suite on HVF/TCG; 12/12 factotumtest twice HVF + once TCG | Host-load timing required a QEMU latency shim on some runs; no tolerance was changed. |
| Minimega | None | Live two-VM mesh arrived in the distributed event, not here. |
| Physical | None | No native compiler or hardware validation yet. |
| Integration | ELF64 landed `fe96a74`; factotum x86_64 `afdfa67`, arm64 `b126e144` | Native `rustc` and self-hosting were still future work. |

The ELF64 work also exposed that build paths could change crate metadata and therefore bytes, and that a page shared by two segments takes the later segment's permission. These were handled explicitly rather than hidden behind a reproducibility or “any static ELF” claim. Dynamic ELF, program interpreters, TLS, and PIE remained refused.

## Deferrals and superseding decisions

- A kill note not waking a rendezvous waiter, `wstat` gaps, and tick-based sleep semantics were recorded kernel limits at the native-std closeout review; later work changed some of them.
- The aarch64 factotum work stayed open until the `#¤` fix on 2026-12-10, even though x86_64 had landed two days earlier.
- Native compiler execution, APEX/Clang, and r9 rebuilding itself were not implied by a working standard library; they are covered by the self-hosting event.
- Current native executables are static ELF64. The former a.out-only native Rust plan and mandatory conversion are superseded.

## Current documentation

- [Native Rust standard library](../../architecture/native-std.md)
- [Identity and credential formats](../../mesh/identity-and-credential-formats.md)
- [Security and safety boundary](../../architecture/security.md)
- [Decision record](../../reference/decisions.md)

## Original records

- [Native-std owner review record](../../../.planning/phases/09-milestone-std-libstd-r9-native-standard-library/09-OWNER-STOP.md)
- [Native-std closeout summary](../../../.planning/phases/09-milestone-std-libstd-r9-native-standard-library/09-15-SUMMARY.md)
- [Native ELF64 execution summary](../../../.planning/phases/09-milestone-std-libstd-r9-native-standard-library/09-18-SUMMARY.md)
- [x86_64 factotum execution summary](../../../.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-01-SUMMARY.md)
- [aarch64 factotum execution summary](../../../.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-02-SUMMARY.md)
