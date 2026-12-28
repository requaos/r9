# Native Rust standard library

> **Status:** Current implementation; verification boundaries noted below.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** `sys/src/libstd_r9` architecture, static ELF64 loading, `std::os::{fd,r9}`, supported behavior, unsafe-code boundaries, and host/QEMU evidence limits. The active targets are x86_64 and aarch64. riscv64 source scaffolding is not an active kernel or std gate.

`libstd_r9` is upstream Rust `std` with an r9 overlay, not a new standard library and not a POSIX shim. Backends call Plan 9 syscalls directly. Programs use ordinary `fn main`, `std`, and no libc, then link as static ELF64 executables that the kernel reads by program headers.

## Architecture and build

`xtask/src/std_overlay.rs` copies the pinned nightly's `library/` into `target/std-overlay/library`, applies 33 counted exact-string edits, and places `sys/src/libstd_r9/overlay/files/std/src` over that copy. A moved upstream anchor fails the build by name instead of silently dropping an r9 arm. `xtask/src/std_build.rs` then runs `cargo rustc -Zbuild-std=std,panic_abort -Zbuild-std-features=compiler-builtins-mem` and stages `target/std/<arch>/<program>.elf`.

```mermaid
flowchart LR
    SRC["Pinned rust-src library/"] --> COPY["target/std-overlay/library"]
    EDITS["33 anchored edits<br/>xtask/src/std_overlay.rs"] --> COPY
    OVERLAY["r9 backend files<br/>sys/src/libstd_r9/overlay/files/std/src"] --> COPY
    COPY --> BUILD["cargo rustc -Zbuild-std<br/>xtask/src/std_build.rs"]
    TARGET["Custom target JSON<br/>static, rust-lld, panic abort"] --> BUILD
    LD["Page-separated linker script<br/>sys/src/libstd_r9/ld"] --> BUILD
    BUILD --> ELF["target/std/&lt;arch&gt;/&lt;program&gt;.elf"]
    ELF --> LOAD["Kernel ELF64 reader<br/>port/src/elf.rs and port/src/image.rs"]
    LOAD --> RUN["EL0 process<br/>_start in sys/pal/r9/rt.rs"]
```

The target JSONs select `"os": "r9"`, static relocation, rust-lld, panic abort, and no native thread-local storage. x86_64 enables MMX/SSE/SSE2/FXSR; aarch64 enables strict alignment and NEON. The linker scripts place text, read-only data, and writable data/bss on separate pages, starting at `0x200000` on x86_64 and `0x10000` on aarch64. Symbols remain for `cargo xtask symbolize`; DWARF is not emitted by the example profiles.

The build removes Cargo's `--cap-lints allow` only for the `std` crate through the xtask `RUSTC_WRAPPER`. This makes the overlay's `forbid(unsafe_code)` and std's own crate attributes effective. `xtask/src/overlay_lints.rs` separately scans every overlay file for the `SAFETY:` rule and the floor/signature allowlists.

## Static ELF64 contract

`port/src/elf.rs` reads the 64-byte ELF header and 56-byte program headers, not sections, symbols or relocations. It accepts only little-endian ELF64 `ET_EXEC` for the current machine, with at most 64 program headers and 16 loadable segments. It rejects:

- `ET_DYN` (position-independent executables), `PT_INTERP`, `PT_DYNAMIC`, and `PT_TLS`;
- empty loads, file length greater than memory length, writable-executable loads, and entries outside executable segments;
- overlapping or inconsistent loads, loads at or above `USTOP`, truncated files, and read-only loads whose file offset and address disagree modulo the page;
- private or shared page keys above 16 TiB.

`port/src/image.rs` merges accepted loads into the common image table. Each page has one kind and one backing rule: executable, read-only data, writable file-backed data, or zero fill. The heap starts at the page after the whole image. Plan 9 `a.out` remains accepted and feeds the same table.

At entry, `_start` in `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs` reads the kernel's `[argc][argv…]` block and calls rustc's generated C `main`. Its return code becomes a Plan 9 exit message. The kernel supplies the Tos pointer in AX on x86_64 and x0 on aarch64, with SP on the argument block.

The syscall ABI is not the C ABI:

| Target | Number | Arguments | Trap | Result |
|---|---|---|---|---|
| x86_64 | BP | eight-byte slots at user SP+8 | `SYSCALL` | AX |
| aarch64 | x0 | eight-byte slots at user SP+8 | `SVC #0` | x0 |

A failure returns `-1` and the kernel's `errstr`, which the overlay interns as an `io::Error`. The raw wrappers live only in `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs`.

## Runtime subsystems

| Area | Current behavior and principal source |
|---|---|
| Files and paths | `sys/src/libstd_r9/overlay/files/std/src/sys/fs/r9.rs` uses `open`, `create`, `pread`, `pwrite`, `seek`, `stat`, `fstat`, `remove`, `dup`, and `fd2path`. Stream I/O uses offset `-1`; `dup` shares the open file's one offset. stat(5) records are decoded as 41 fixed bytes followed by four length-prefixed strings. Directories are read as whole records. `canonicalize` retains a lexical clean only when it identifies the same file, because `..` through a mount is the server's. |
| Allocation | `sys/src/libstd_r9/overlay/files/std/src/sys/alloc/r9.rs` uses dlmalloc over `brk` for ordinary layouts. Layouts of at least 2 MiB with page-or-smaller alignment use one `shared`, `SG_CEXEC` segment of length `0xffff_f000` (4 GiB minus one page), backed on demand and managed through 1,024 spans. `segfree` returns pages zeroed. Over-page alignment, arena exhaustion, or attach failure falls back to the break. |
| Threads and TLS | `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs` forks `RFPROC|RFMEM|RFNOWAIT|RFSTACK`. A thread is a process with shared heap/statics and spawner stack pages, its own attached stack and read-only guard, and a private Tos pointer to a 256-slot key table. Join uses a shared packet and `waitstop` on `#p/<pid>/ctl` when needed. A panicked, faulted or killed thread yields `Err` on join. |
| Synchronization | `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/futex.rs` and `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/waiters.rs` put upstream futex-shaped mutexes, condvars, `Once`, channels and parker over kernel `rendezvous(2)`. Every waiter has a unique tag. Timed waits use `sleep(2)` and the `r9std: wake` note. Zero-capacity channel packets live on the shared heap, not another thread's stack. |
| Time | `sys/src/libstd_r9/overlay/files/std/src/sys/time/r9.rs` scales `RDTSC` or `CNTVCT_EL0` by `tos->cyclefreq` for `Instant`, with no syscall. `SystemTime` opens, reads and closes `#c/bintime` for nanoseconds since the epoch. Missing clock rate or unreadable `#c/bintime` panics. |
| Processes and environment | `sys/src/libstd_r9/overlay/files/std/src/sys/process/r9.rs` builds argv, streams, directory and environment in the parent, then fork/exec's with copied descriptor, namespace, environment, note and rendezvous groups. A close-on-exec status pipe distinguishes exec success from setup failure. A waiter thread awaits the child. `sys/src/libstd_r9/overlay/files/std/src/sys/env/r9.rs` maps variables to `/env` files; `sys/src/libstd_r9/overlay/files/std/src/sys/pipe/r9.rs` uses `pipe(2)`. |
| Networking | `sys/src/libstd_r9/overlay/files/std/src/sys/net/connection/r9.rs` maps sockets to kernel IP conversations under `/net/<protocol>` or `#I0`. TCP uses `clone`, `announce`, `listen`, and `connect`; UDP uses `headers` mode with a 52-byte header. `sys/src/libstd_r9/overlay/files/std/src/sys/net/hostname/r9.rs` reads `#c/sysname` and falls back to `r9`. |
| Other basics | `sys/src/libstd_r9/overlay/files/std/src/sys/random/r9.rs` reads `#c/urandom`; `sys/src/libstd_r9/overlay/files/std/src/sys/stdio/r9.rs` uses descriptors 0–2; `sys/src/libstd_r9/overlay/files/std/src/sys/args/r9.rs` reads the entry argument block; `sys/src/libstd_r9/overlay/files/std/src/sys/io/is_terminal/r9.rs` recognizes the console. |

### Process lookup and status

A bare program name is searched in the command's `path` list, then `PATH`, and finally `/bin` if not already present. A name containing `/` or beginning with `#` is executed as written. The current directory is not searched unless `path` names it. A failed candidate does not stop the search. Empty status means code 0, a decimal message is that code, and any other exit text remains a message rather than a code. `Child::kill` writes `kill` to `/proc/<pid>/note`.

This is newer than the older prose and upstream-result notes that said `Command` searched no `PATH`. Current source and current stdsuite tests are the authority here.

### Thread lifecycle limits

The runtime has real limits, not a general pthreads implementation:

- every thread consumes a kernel process slot and an attached stack;
- a thread that dies without its last step runs no thread-local destructors and leaks its closure, and `thread::scope` does not return around that case;
- a main thread killed outright can leave family threads behind. Exit closes the program's descriptors when family slots remain, allowing pipe readers to finish;
- a kill note **does** interrupt a process parked in `rendezvous(2)` on current kernels, returning `rendezvous: interrupted` before note delivery. The older limitation recorded in `sys/src/libstd_r9/README.md` and `upstream/RESULTS.md` is historical, not current behavior.

Sleep is still tick-rounded and can end as much as one tick early, which is below `std`'s ideal minimum-duration guarantee. `Instant` is monotonic counter time, not proof of wall-clock accuracy.

## `std::os::fd`

`std::os::fd` provides upstream-shaped `RawFd`, `OwnedFd`, `BorrowedFd`, and conversion traits over kernel descriptor numbers.

- `OwnedFd` closes on drop and `try_clone` uses `dup(2)`, sharing the open file's offset.
- `BorrowedFd` carries a lifetime and does not close.
- `File`, both pipe ends, child streams, standard streams and their locks offer the documented conversions. `AsFd` and `AsRawFd` are also available for `TcpStream`, `TcpListener`, and `UdpSocket`.
- Socket types deliberately do **not** round-trip through `OwnedFd`: a conversation also needs its number, tree and addresses, which a raw descriptor alone cannot reconstruct.
- `IsTerminal` works for the descriptor types.

The implementation is in `sys/src/libstd_r9/overlay/files/std/src/os/fd/{mod,raw,owned}.rs`. This directory is a signature directory: upstream-required `unsafe fn` declarations are allowed, but unsafe operations are not. Adoption and borrowing of descriptors are confined to the `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs` floor.

## `std::os::r9`

`std::os::r9` is r9's platform module, declared stable by the overlay. It exposes the following current surface:

| API | Behavior |
|---|---|
| `bind`, `unmount` | Change the caller's namespace with `MountFlags::{MREPL,MBEFORE,MAFTER,MCREATE,MCACHE}`. Unmount can select one source or the whole mount point. |
| `mount` | Mount a conversation descriptor with attach name and flags. The descriptor stays open. An authentication descriptor is refused. `MountFlags::MAEAD` instead requests the 9P2000.aead bootstrap through `/mnt/factotum/rpc`; it is not an `afd`. |
| `rfork_self` | Apply `Rfork` to the caller alone, with `RFPROC` stripped so the call cannot return twice. Copy or empty the descriptor, namespace, environment, note or rendezvous group. `RFNOLEGACY` is also exposed. |
| `post_service` | Create `/srv/<name>` at 0600 with `OCEXEC|ORCLOSE` and write only the descriptor's decimal number. The returned posting and its duplicates keep the service alive until the last close. |
| `fork`, `wait`, `WaitMsg` | `fork` uses `RFPROC|RFFDG|RFREND` and runs a `FnOnce() -> !` closure. It is unsafe because the child sees the whole address space: the caller must be single-threaded or exec immediately and must not touch the parent's large arena. The child detaches that arena before running. `wait` returns a child's pid and exit message, or `None`. |
| `exit` | Exit with the supplied Plan 9 message, without flushing std buffers. |
| `MappedSegment` | Attach a file-backed segment with `segattach_fd`, expose slices, and detach on drop. |
| `fs` extensions | `OpenOptionsExt` adds mode, close-on-exec and remove-on-close; `PermissionsExt` and `DirBuilderExt` carry mode words; `MetadataExt` exposes device, qid, mode, length, times, type and owner strings. |
| `process::CommandExt::exec` | Replace the current image with the command, applying only configured streams, directory and environment. Descriptors above 2 and the note group remain, unlike `spawn`. |
| `note::on_note` | Install the process's one note handler. The std wake note is answered first. The handler should use atomics only: no lock, allocation, write, or `noted` call. |

`os/r9` is also a signature directory because `fork` requires an unsafe declaration. Other functions are safe to call. The unsafe work belongs in the raw/runtime floors, not in the public module.

## Supported behavior and explicit limits

### Filesystem and metadata

- Hard and symbolic links, file locks, and truncating an already-open descriptor are unsupported. `File::created` is unsupported because stat(5) has no creation time.
- `fsync` and `datasync` return success without a separate sync operation; a completed write means the file server answered, not a distinct durability barrier. Do not confuse this with the authenticated protocol's `Tsync` support where configured.
- `rename`, mode changes and time changes use `wstat`/`fwstat`. Mounted 9P servers can accept or refuse them; local devices that do not support them return `Unsupported`. Setting times is therefore not universally unsupported, but it is server-dependent.
- `std::env::home_dir` is `None`, and `split_paths`/`join_paths` are unsupported.
- `std::net` refuses nonblocking mode, read/write timeouts, shorter connect deadlines, peek, linger-on, read-half shutdown, IPv6-only listeners, broadcast and multicast knobs with `Unsupported`. Hostnames resolve through `/net/cs` when available; without a connection server only literal addresses work.

### Allocator and fork discipline

A child forked to exec must not allocate between fork and exec. A child kept in the image through `std::os::r9::fork` detaches the parent's large arena before its closure and must not read, write or drop the parent's large buffers. The arena's 1,024-span limit and over-page alignment fallback remain in force.

### Unsafe-code boundary

The only floor files are `sys/src/libstd_r9/overlay/files/std/src/sys/alloc/r9.rs`, `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/mod.rs`, `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs`, `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs`, and `sys/src/libstd_r9/overlay/files/std/src/sys/thread_local/key/r9.rs`. Every other non-signature overlay file must forbid unsafe code. `os/fd` and `os/r9` may declare required unsafe signatures but may not perform unsafe operations. The current inventory is audited in [UNSAFE-AUDIT.md](../../UNSAFE-AUDIT.md).

## Evidence and test limits

| Area | Implementation | Host evidence | QEMU aarch64 | QEMU x86_64 | minimega | Physical | Remaining work |
|---|---|---|---|---|---|---|---|
| Overlay and pure cores | **Current implementation** | **Host evidence:** `cargo xtask test-user` runs pure-core unit tests and compiles thin shells; `cargo test -p xtask --lib overlay_lints` passed 9 tests; `xtask/tests` covers futex waiters, wait messages and family tables | Not guest evidence | Not guest evidence | Not established by this page | Not established by this page | A thin shell compiling is not proof of its guest behavior |
| r9 stdsuite | **Current implementation** | **Host evidence:** test sources and host-compiled helpers | **QEMU evidence:** current gate pin is 156 passed, 0 failed, 16 ignored; `docs/r9-x64-gate-venues.md` records 29/29 held with the positive rendezvous-note test | **QEMU evidence:** `boot-r9-std-suite-x64` is the suite venue; not rerun here | Not established by this page | Not established by this page | Keep ignored fixtures and timing limits visible |
| Upstream std tests | **Current implementation** | **Host evidence:** build machinery in `xtask/src/std_upstream.rs` | **QEMU evidence:** `sys/src/libstd_r9/upstream/RESULTS.md` records 460 passed, 3 failed, 35 ignored across 28 programs on aarch64, with `run-time-detect` empty there | **QEMU evidence:** the same ledger records 461 passed, 3 failed, 35 ignored on x86_64 | Not established by this page | Not established by this page | The ledger's two path expectation failures and one process-spawning failure are explained there; older behavior notes are not a current support matrix |
| Static ELF and runtime | **Current implementation** | **Host evidence:** `port/src/elf.rs` and `image.rs` unit tests | **QEMU evidence:** `elftest` and std gates are documented in `HowItWorks.md`; not rerun here | **QEMU evidence:** same; not rerun here | Not established by this page | Not established by this page | riscv64 and physical-board std validation remain outside the active evidence set |

The upstream-results file is a captured ledger, not a promise that every upstream test now passes. Its older `137 passed / 15 ignored` stdsuite count and statements about no `PATH` search and no rendezvous-note interruption have been superseded by current code and current gate pins. Use current source, `xtask/src/std_upstream.rs::PINS`, and named gate captures when assessing support.

No QEMU, minimega, or physical run was performed for this page. The native-std build and guest suites must not be inferred from host-only tests. In the final verification run, `cargo xtask test` exited 0 including the `test-user` leg; isolated `cargo xtask test-user` runs under parallel host load hit the per-core 1-second timing guard (`discover` 1.37 s, `enrollsrv` 1.25 s, and `inst` 3.27 s on separate loaded runs), while the same test bodies passed when run without that contention. An earlier run also exited 1 on the final meshviz leg reporting no tests. `cargo test -p xtask --lib std_upstream` also found one current failure: `the_suite_image_is_the_chain_s_and_the_targets` reports that `suite.toml` differs from what `cargo xtask std-upstream-manifest` would generate. The other 17 selected tests passed. These failures are verification limits, not evidence of a clean suite.
