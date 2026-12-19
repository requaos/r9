# Vendored APEX for r9

This directory is a provenance-pinned copy of
[`Harvey-OS/apex`](https://github.com/Harvey-OS/apex), the ANSI/POSIX
environment for Harvey built around musl libc, with the small r9 seam
needed to build it for `x86_64-unknown-none-elf` and
`aarch64-unknown-none-elf` with Clang and `ld.lld`.  It is the C runtime
for Phase 15 (`SELF-03`), and it is deliberately isolated from r9's
kernel crates, the root flake, and classic Harvey APE.

## Provenance

| Item | Value |
| --- | --- |
| Upstream | `https://github.com/Harvey-OS/apex` |
| Pinned commit | `69a3a102f2b8cb21fee3271b49c6ed25fb901f02` (`master`, 2019-10-11) |
| Pin date | 2026-12-11 |
| Vendoring method | `git archive`/`tar` of the upstream work tree at the pinned SHA, excluding `.git` |
| Upstream file count | 964 files (before the local additions below) |
| Licenses | `LICENSE` (Plan 9/Lucent terms, retained verbatim) and `LICENSE.mit` (musl's MIT terms, retained verbatim) |

APEX is commonly described as MIT-licensed because its musl-derived
portion is MIT (`LICENSE.mit`).  The Plan 9-derived files retain the
Lucent Public License / GPL terms in `LICENSE`; that file is kept
unchanged.  Nothing in this directory relicenses either portion.

The syscall table input is also pinned:

| Item | Value |
| --- | --- |
| Upstream | `https://github.com/requaos/harvey` |
| Pinned commit | `c697666ba315f137ca2fd11768f835d04bd9f018` (r9's root `flake.lock`) |
| File | `sys/src/libc/9syscall/sys.h` |
| Local copy | `sys/harvey_sys.h` (byte-for-byte, SHA-256 `1bdee4f1bbf3471b28dfc934b5c0cc898902d7f17cc9fe4e28d0aa47a0aecec8`) |
| Pin date | 2026-12-11 |

## What is local, and what is not

Upstream source files were edited only for the additive integration
items listed under "Upstream file edits" below (declarations/constants
for the LLVM Support floor, the Makefile member list, and the smoke and
symbol-floor tests).  All r9-specific behavior is additive: new
headers, new assembly, new runtime files, a new generator, and
build/test scripts.  Every added, edited or renamed path is enumerated
here — there are zero silent forks.

### Additions

* `README.md` — this provenance statement.  Upstream's README is kept
  as `README.upstream.md` (the only rename).
* `Makefile` — standalone Clang/`ld.lld` cross-build for
  `libapex.a` and the C/C++ smoke programs on both targets.
* `flake.nix`, `flake.lock` — standalone devshell pinning
  `pkgs.clang`, `pkgs.llvmPackages.clang-unwrapped`, `pkgs.lld`,
  `pkgs.llvm` and `pkgs.gnumake` at r9's nixpkgs revision.
* `sys/harvey_sys.h` — the pinned Harvey `sys.h` input described above.
* `sys/r9_sys.h` — generated syscall numbers, r9 flags, and prototypes.
* `arch/x86_64/syscall_stubs.S` — generated r9 x86_64 stubs.
* `arch/aarch64/syscall_stubs.S` — generated r9 aarch64 stubs.
* `arch/aarch64/include/stdarg.h` — arm64 `va_list` builtins.
* `arch/aarch64/include/float.h` — arm64 IEEE constants and the
  `IEEE_8087` selection the dtoa code needs.
* `arch/aarch64/include/atomic.h` — arm64 atomic builtins.
* `arch/aarch64/include/ureg.h` — a compile shim; the real note frame is
  r9's `TrapFrame`, not libc's.
* `ld/x86_64-r9-user.ld`, `ld/aarch64-r9-user.ld` — the r9 one-load-per-
  permission layout (modeled on `sys/src/libstd_r9/ld/`).
* `runtime/crt0_x86_64.S`, `runtime/crt0_aarch64.S` — process entry for
  r9's kernel-provided argc/argv stack, with the argv NULL terminator
  passed as an empty envp.
* `runtime/apex_r9_runtime.c` — the r9 seam APEX expects from a host
  libc: fd table, errno, `sbrk` over `brk_`, APEX's four-argument
  `segattach` wrapper over r9's five-argument form, three-argument
  `seek`, `readv`/`writev`, and the plain memory/string primitives.  No
  `mmap` path exists here.
* `runtime/apex_r9.h` — the shared raw-r9 prototypes, including the
  five-argument `r9_segattach`, 64-bit `segfree`/`segdetach`, and the
  four-argument `seek`/`pread`/`pwrite`.
* `runtime/apex_r9_alloc.c` — `malloc`/`calloc`/`realloc`/`free`,
  `posix_memalign` and `aligned_alloc`: a boundary-tagged first-fit heap
  over `sbrk`, and `r9_segattach(0, "shared", 0, len, -1)` for
  allocations at or above 256 KiB, released with `segfree` and
  `segdetach`.  Blocks carry an offset plus a self pointer immediately
  before the returned data so arbitrary C11/C++17 alignments coalesce
  and realloc correctly through the same `free` path.
* `runtime/apex_r9_stat.c` — `convM2D`/`convD2M`/`sizeD2M`, the Plan 9
  stat(5) conversion APEX's `dirstat`/`dirread` expect from the host.
* `runtime/apex_cxx.cpp` — `operator new`/`delete` (including the C++17
  aligned and nothrow forms over `posix_memalign`/`malloc`/`free`),
  weak `std::nothrow`, `__cxa_atexit`/`__cxa_thread_atexit` (128-entry
  table drained through APEX `__atexit`), `__cxa_pure_virtual` and
  `__cxa_deleted_virtual`, built with `-fno-exceptions -fno-rtti`.
* `include/pthread.h` — minimal single-threaded mutex, `pthread_once`
  and TLS-key declarations for LLVM Support and C++17 `std::mutex` /
  `std::call_once`; no `pthread_create` (r9 stage-0 is single-threaded).
* `runtime/apex_r9_posix.c` — the POSIX/C++17 support floor over the
  existing r9 syscalls: `clock_gettime`/`clock_getres` (via `nsec()`),
  `realpath` (via `open` + `fd2path`), `getpagesize`, `quick_exit`,
  `llabs`/`lldiv`, the math wrappers (`sqrt`/`sqrtf`, `abs`, `round`/
  `roundf`/`lround`, `logb`, `log1p`/`log1pf`, `rint`/`rintf`, `log2`/`log2f`/
  `log2l`, plus `ceilf`/`floorf`/`fabsf`; `sqrt`/`sqrtf` and
  `rint`/`rintf` use direct hardware instructions so they never recurse
  into themselves under `-fno-builtin`), `usleep`/`getsid`,
  `getrusage`, `getrlimit`/`setrlimit` no-ops, `getpwuid_r`/`getpwnam_r`,
  `strsignal`, `strpbrk`, `fchown` (ENOSYS), and the single-threaded
  `pthread_mutex_*`/`pthread_once`/`pthread_key_*` implementations.
  Its C-locale-only libc++ floor provides dummy `newlocale`/`duplocale`/
  `freelocale`/`uselocale`, `strto*_l`, `strcoll_l`/`strxfrm_l`,
  `toupper_l`/`tolower_l`, `strftime_l`, `wcsxfrm_l`, `mbsnrtowcs` and
  `wcsnrtombs` (C locale only; no locale files).  No new syscall and no
  `mmap` path is added.
* `include/__external_threading` — libc++'s external threading API for
  the single-threaded r9 stage-0 runtime: mutexes/TLS/once reuse the
  APEX pthread floor; condition variables are no-ops; `pthread_create` is
  never provided and `__libcpp_thread_create` returns `ENOSYS`.  This
  keeps libc++ 22's `std::mutex`/`std::condition_variable`/`std::future`
  headers available to LLVM even with `LLVM_ENABLE_THREADS=OFF`.
* `include/machine/endian.h` — minimal `<machine/endian.h>` for LLVM's
  `ADT/bit.h` on non-Linux POSIX targets (r9 is little-endian).
* `runtime/crt0_{aarch64,x86_64}.S` + `ld/*-r9-user.ld` — keep the ELF
  `.init_array` (in `.data` between `__init_array_start`/`_end`) and
  run its constructors before `main`; constructors may clobber
  caller-saved registers, so argc/argv/envp are held in callee-saved
  slots across the calls and the global `environ` is seeded from the
  kernel-provided envp slot before constructors/main (LLVM calls
  `getenv` during static initialization).  This lets C++ global objects
  initialize without changing the 3-LOAD layout or adding a syscall.
* `runtime/setjmp_aarch64.S`, `runtime/setjmp_x86_64.S` — real
  `setjmp`/`longjmp`/`sigsetjmp`/`siglongjmp` over a 24-word `jmp_buf`
  (callee-saved GPRs, SP/LR or RIP, and aarch64 d8-d15); libc++ and LLVM
  treat `std::terminate`/error paths as non-local-jump safe.  Built into
  `libapex.a` on both architectures.
* `runtime/apex_r9_strtod.c` — narrow `strtof`/`strtod`/`strtold` over
  APEX's musl `__floatscan` engine (upstream ships only the wide
  `wcstod.c` scanners; libc++'s `std::sto{f,d,ld}` needs the narrow
  entry points).
* `runtime/apex_r9_c23.c` — the additive ISO C23 libc surface:
  `memset_explicit` (volatile stores plus a compiler barrier),
  `memccpy`, `free_sized`/`free_aligned_sized` over `free`, `memalignment`,
  `timespec_get`/`timespec_getres` over the existing
  `clock_gettime`/`clock_getres` wrappers, and a pure-C UTC `timegm` over
  calendar arithmetic.  No new syscall and no `mmap` path is added.
* `include/unwind.h` — minimal Itanium `_Unwind_Exception`/reason-code
  declarations so libc++abi's no-exceptions translation units typecheck
  without a linked unwinder.
* `include/stdckdint.h` — ISO C23 checked integer arithmetic
  (`ckd_add`/`ckd_sub`/`ckd_mul`) over Clang's `__builtin_*_overflow`.
* `include/stdbit.h` — ISO C23 bit and byte utilities: endianness macros,
  the typed `_uc`/`_us`/`_ui`/`_ul`/`_ull` families and `_Generic`
  dispatchers, with explicit zero-input guards before Clang's
  `__builtin_clz`/`__builtin_ctz`/`__builtin_popcount` builtins.
* `amd64/include/cpuid.h` — minimal x86 `cpuid` inline helpers for
  compiler-rt builtins (`cpu_model/x86.c`) under `-nostdinc`.
* `runtime/compiler_rt/` — the compiler-rt 21.1.8 soft-float
  `__*tf2`/`__*tf3` subset aarch64 needs for `long double` in
  `vfprintf`, with LLVM's `LICENSE.TXT` and a provenance note.  Built
  into the aarch64 archive only.
* `include/new` — the minimal freestanding `<new>` declaring the
  replaceable global allocation operators, including the C++17
  `nothrow_t`/`align_val_t` and aligned new/delete forms.
* `tools/gen_syscalls/` — the zero-dependency, `#![forbid(unsafe_code)]`
  Rust generator (`--check` included) and its tests.
* `tests/hello.c` — the first static ELF64 C smoke program.
* `tests/apex_c_smoke.c` — the expanded C smoke: allocator (including a
  `>= 2 MiB` `segattach`/`segfree` allocation), strings,
  `printf`/`snprintf`/`fprintf`, direct `write`, stdio file I/O,
  descriptors, a `#c/pid` open/read/close, and errno.
* `tests/apex_cpp_smoke.cpp` — classes, templates, `new`/`delete`, a
  virtual call, RAII destructors, and `strlen`/`memcpy`, built with
  `-fno-exceptions -fno-rtti`.
* `tests/apex_c23_smoke.c` — C23 language, `<stdckdint.h>`, `<stdbit.h>`
  and C23 libc smoke built with `clang -std=c23 -Werror=strict-prototypes`
  for both targets; `tests/apex_c23_embed.txt` is its `#embed` fixture.
* `tests/apex_cxx17_smoke.cpp` — C++17 STL smoke (`std::vector`,
  `std::string`, `std::unordered_map`, `std::sort`, `std::unique_ptr`,
  aligned `new`, `posix_memalign`) linked against `libc++.a` +
  `libc++abi.a` + `libclang_rt.builtins.a` + `libapex.a`; built and
  validated by `gates/apex/apex-cxx17-smoke-a64.sh`.
* `tests/check_elf.sh` — the `llvm-readelf` contract check (ELF64
  little-endian ET_EXEC, at most sixteen LOADs, one permission per
  LOAD, page alignment, file bytes inside the image, entry inside an
  executable LOAD, no interpreter/dynamic section/TLS, nothing at or
  above USTOP, zero undefined symbols).
* `tests/check_symbols.sh` — the archive coverage check for the C,
  C++ and r9 seam symbols `libapex.a` promises.
* `tests/verify.sh` — one-command verification.
* `.gitignore` — ignores `/build/` and the generator's `target/`
  (the only edited upstream file, besides the README rename).

### Upstream file edits

The LLVM Support floor requires a handful of declarations and
constants in upstream headers.  These are the only edited upstream
files; each edit is additive:

* `Makefile` — compiles the new `runtime/apex_r9_posix.c`,
  `runtime/apex_r9_strtod.c` and `runtime/apex_r9_c23.c` members, and
  builds/checks `apex_c23_smoke.elf` with `clang -std=c23` on both
  architectures.
* `include/time.h` — `CLOCK_*` IDs, `clock_gettime`, `clock_getres`,
  `TIME_UTC`/`TIME_MONOTONIC`, `timespec_get`, `timespec_getres`, `timegm`.
* `include/unistd.h` — `_SC_PAGESIZE`/`_SC_PAGE_SIZE`,
  `_SC_NPROCESSORS_{ONLN,CONF}`, `_SC_PHYS_PAGES`, `_SC_AVPHYS_PAGES`,
  `_SC_GETPW_R_SIZE_MAX`, `_SC_IOV_MAX`, `getpagesize`.
* `include/stddef.h` — `max_align_t` and `__builtin_offsetof` for C++17
  constant-expression `offsetof`; C23 `nullptr_t` and `unreachable()`.
* `include/stdbool.h` — C23 keyword guard: `bool`/`true`/`false` and
  `__bool_true_false_are_defined` are macros only before C23 and outside
  C++.
* `include/assert.h` — C23 keyword guard: `static_assert` is a macro only
  before C23 and outside C++.
* `include/limits.h` — C23 scalar width macros (`BOOL_WIDTH` through
  `ULLONG_WIDTH`, `BITINT_MAXWIDTH`).
* `include/stdint.h` — `int_fast16_t`/`int_fast32_t` and
  `uint_fast16_t`/`uint_fast32_t`; C23 width macros (`INT8_WIDTH` through
  `UINTMAX_WIDTH`, `SIZE_WIDTH`, `PTRDIFF_WIDTH`, `BITINT_MAXWIDTH`).
* `include/inttypes.h` — the `PRI*` format macros (`PRIu64`/`PRIx32`/…)
  LLVM Support uses.
* `include/stdint.h` — `INT64_MIN/MAX`, `UINT64_MAX` and
  `INT64_C`/`UINT64_C` use explicit 64-bit `LL`/`ULL` suffixes.
* `include/unistd.h` — `_POSIX_TIMERS`/`_POSIX_MONOTONIC_CLOCK` so
  libc++ selects its clock_gettime `steady_clock` path; `usleep`,
  `gethostname`, `getsid`, and C++ `__asm__` aliases (`__chdir`, `__pipe`,
  `__dup`, `__close`, `__read`, `__write`) so C++ code calls POSIX names
  without the C macro spellings.  `include/fcntl.h` and
  `include/sys/stat.h` do the same for `open`, `stat` (`__stat_ap`) and
  `fstat` (`__fstat`), and add `S_ISSOCK`.
* `include/stdlib.h` — `noreturn` attributes on `abort`/`exit`/`_Exit`/
  `quick_exit`, `strtof_l`/`strtod_l`/`strtold_l` declarations.
* `include/ctype.h`, `include/string.h`, `include/time.h` —
  `tolower_l`/`toupper_l`, `strcoll_l`/`strxfrm_l`, `strftime_l`.
* `include/signal.h` — POSIX `sa_handler` is `void (*)(int)` (including
  `SIG_DFL`/`SIG_ERR`/`SIG_IGN`); `signal` has the strict
  `void (*signal(int, void (*)(int)))(int)` prototype for C23.
* `src/ap/plan9/signal.c` — matches the strict `signal` prototype and
  casts at the internal three-argument Plan 9 handler boundary.
* `include/setjmp.h` — 24-word `jmp_buf`/`sigjmp_buf`, `returns_twice`
  and `noreturn` attributes.
* `include/stdio.h` — `remove` declared as a function under `__cplusplus`
  instead of the C `#define remove __remove` macro that collided with
  libc++'s `std::ranges::remove` CPO.
* `include/stdlib.h` — `realpath`, `posix_memalign`, `aligned_alloc`,
  `_Exit`, `quick_exit`, `lldiv_t`/`llabs`/`lldiv`, and
  `strtof`/`strtold`; C23 `free_sized`, `free_aligned_sized`,
  `memalignment`.
* `include/string.h` — `strsignal` declaration; C23 `memset_explicit`
  declaration and the standard `const` `memccpy` parameter type.
* `include/unistd.h` also declares `fchown`.
* `include/sys/stat.h` — `S_ISLNK` under `_BSD_EXTENSION` (matching
  `S_IFLNK`) and `fchmod` declaration, needed by LLVM's `Path.inc`.
* `include/sys/resource.h` — `RUSAGE_*`, `rlim_t`/`struct rlimit`,
  `RLIMIT_*`, `getrusage`, `getrlimit`, `setrlimit`.
* `include/sys/ioctl.h` — `struct winsize` and `TIOCGWINSZ` so LLVM's
  `Process.inc` compiles (the r9 `ioctl` still returns `ENOTTY`).
* `include/pwd.h` — `getpwuid_r`/`getpwnam_r` declarations.
* `src/ap/posix/sysconf.c` — answers the new `_SC_*` queries.
* `runtime/apex_r9_alloc.c` — alignment-aware `Block` header and
  `posix_memalign`/`aligned_alloc` on the existing zero-`mmap` heap.
* `runtime/apex_cxx.cpp` — C++17 nothrow/aligned global new/delete.
* `runtime/apex_r9_posix.c` — `quick_exit`, `llabs`/`lldiv`, math,
  locale and `usleep`/`getsid` wrappers.
* `runtime/apex_r9_runtime.c` — Plan 9 compat shims needed by APEX/libc++
  (`_finishing`, `_sessleader`, `_finish`, `_ultoa`, `_notetramp`);
  `strtol`/`strtoul`/`strtoll`/`strtoull` accept C23 `0b`/`0B` prefixes
  when `base == 0` or `base == 2`.
* `src/ap/stdio/vfprintf.c` — C23 `%b`/`%B` binary formatting and the
  `%wN`/`%wfN` fixed-width length modifiers.
* `src/ap/stdio/vfscanf.c` — C23 `%b`/`%B` binary scanning and the
  `%wN`/`%wfN` fixed-width length modifiers.
* `src/ap/stdlib/intscan.c` — accepts C23 `0b`/`0B` prefixes for base 0
  and base 2, so `vfscanf` `%b` and `%i` see them too.
* `runtime/crt0_aarch64.S`, `runtime/crt0_x86_64.S`,
  `ld/aarch64-r9-user.ld`, `ld/x86_64-r9-user.ld` — call `.init_array`
  constructors before `main` and keep `.init_array` in `.data`
  (`__init_array_start`/`__init_array_end`), without changing load
  permissions or segment count.
* `tests/apex_c_smoke.c` — runtime smoke for the new wrappers, aligned
  allocation, `strto*`, float math, `setjmp`/`longjmp` and C-locale calls.
* `tests/check_symbols.sh` — requires the new C/C++/r9 seam and C23
  symbols in `libapex.a` (`memset_explicit`, `memccpy`, `free_sized`,
  `free_aligned_sized`, `memalignment`, `timespec_get`,
  `timespec_getres`, `timegm`) and forbids a defined `mmap`.

`README.md` and `.gitignore` remain the bookkeeping files described
under provenance.  The full LLVM/LLD gap audit lives in
`tools/r9-toolchain/patches/LLVM-APEX-GAPS.md` at the repository root.

### Deliberately not compiled

The Makefile compiles the portable C set under `src/ap/` and excludes
the Plan 9 compiler's architecture trees (`386`, `amd64`, `arm`, `mips`,
`power`, `sparc`), `src/ap/crt/*`, and the host-facility files whose
roles the r9 seam supplies:

* `src/ap/bsd/ioctl.c` — `runtime/apex_r9_runtime.c` returns `ENOTTY`
  for the only probe APEX makes.
* `src/ap/gen/abort.c` — the local `abort` exits through `_exits`
  instead of dragging in the Plan 9 `kill` path.
* `src/ap/gen/calloc.c`, `src/ap/plan9/malloc.c` — the local allocator
  replaces the Plan 9 bucket heap so large allocations can ride
  `segattach` and `segfree`.
* `src/ap/plan9/_envsetup.c`, `_fdinfo.c`, `_exit.c` — the local fd
  table, errno and exit seam replace them.  APEX's `_envsetup` reads
  `#e` and `/proc`, which this Phase 15 smoke does not require.

Excluded source files are untouched on disk.  The resulting
`libapex.a` contains every portable APEX object plus the generated
stubs, CRT, r9 seam, C++ floor and (on aarch64) the compiler-rt quad
builtins.  `tests/apex_c_smoke.c` pulls `printf` and the buffered stdio
path through the link; on aarch64 those calls reach the vendored
`__addtf3`/`__multf3`/`__eqtf2` helpers rather than an external
compiler-rt library.

## Syscall stubs

`tools/gen_syscalls` parses Harvey's `sys.h` and emits the header and
both stub files deterministically.  The wire form is r9's, not
Harvey's:

* x86_64: the number goes in `%rbp`; the return-address slot is at
  `[rsp]` and arguments at `[rsp+8]` upward; the trap is `syscall`;
  the result returns in `%rax`.  The push sequence mirrors
  `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs`'s `sysN`
  wrappers.
* aarch64: the number goes in `x0`; the reserved LR slot is at `[sp]`
  and arguments at `[sp+8]` upward; the trap is `svc #0`; the result
  returns in `x0`.

The stubs are entered through the C ABI, so the first argument arrives in
`%rdi`/`x0`; the stub saves it before the syscall number overwrites
`%rbp`/`x0`.  (`raw.rs`'s `sysN` take the number as their first C
argument, which is why its copies start one register later.)

`SEEK` is r9's four-argument form (the new offset is written through
`rv`), and `SEGATTACH` is r9's five-argument form
(`attr, class, va, len, fd`, with a full 64-bit `len` and `fd == -1` for
anonymous classes).  `SEGFREE` takes the same full 64-bit `len`.
`R9_RFNOLEGACY` (`1 << 18`) and `R9_RFSTACK`
(`1 << 19`) are r9 additions beyond Harvey's table.  The generated
wrappers are named `r9_bind`, `r9_seek` and `r9_segattach`: `bind(2)`
would collide with APEX's BSD socket `bind`, and the other two are r9's
wider wire forms.  APEX's older three- and four-argument spellings are
provided by `runtime/apex_r9_runtime.c`.

Check for drift with:

```sh
cargo run --manifest-path tools/gen_syscalls/Cargo.toml -- --check
```

or from r9's root:

```sh
nix develop -c cargo run --manifest-path vendor/apex/tools/gen_syscalls/Cargo.toml -- --check
```

The generator resolves `sys.h` from `--sys-h`, then
`$R9_HARVEY_DIR_AMD64`/`$R9_HARVEY_DIR_ARM64`, then the pinned
`sys/harvey_sys.h`.  The devshell exports point at r9's built Harvey
trees, which do not carry sources, so the pinned copy is the normal
standalone input.

## Building

From `vendor/apex`:

```sh
nix develop
make check
```

or directly:

```sh
nix develop ./vendor/apex -c make -C vendor/apex check
```

The outputs are `build/x86_64/libapex.a`,
`build/x86_64/{hello,apex_c_smoke,apex_cpp_smoke,apex_c23_smoke}.elf`, and
the same four ELFs under `build/aarch64/`.  `make check` runs
`tests/check_elf.sh` on all eight, checking the loader contract and a zero
undefined-symbol set; the C23 smoke is compiled with
`clang -std=c23 -Werror=strict-prototypes`.  Builds are freestanding,
static, and use `ld.lld`
with the r9 linker scripts; no host libc is linked.  The C++ smoke is
compiled with `clang++ -fno-exceptions -fno-rtti -nostdinc++` and links
the local `new`/`delete` floor.  Under `-ffreestanding`, Clang mangles a
C++ `main`, so a C++ program's entry point must be declared
`extern "C" int main(int, char **)`.

## Live execution on r9

`gates/apex/apex-smoke-a64.sh` stages the three aarch64 ELFs (C, C++ and
C23) into a disposable copy of the bootfs staging tree, bakes it with the
host `mkpaqfs`, boots the `aarch64` virtshell kernel under QEMU, and runs
all three programs from `rc`.  The gate writes only under
`target/gates/apex-smoke-a64/`; it never edits `xtask/manifests/`.  It
validates all six ELFs with `r9-elfcheck --deny-warnings` before boot,
and asserts the C/C++/C23 pass markers plus a clean exit-0 wait record
(`process N exited: ""`).  `gates/apex/apex-smoke-a64.sh` and its
companion `gates/apex/apex-smoke-a64.expect` were edited locally to stage
`apex_c23_smoke`, add it to the pre-boot `r9-elfcheck` set, and assert
its `APEX-C23-SMOKE PASS` marker and clean exit.

The first live runs exposed three issues, all fixed locally:

| RED | GREEN |
| --- | --- |
| `make check` left a stale `src/ap/plan9/malloc.o` in `libapex.a`, so the linked `malloc` was Plan 9's bucket heap, not `runtime/apex_r9_alloc.c`; the first `malloc` wrote past the break and the process died `"fault"`. | The archive rule removes `$(LIB)` before `ar rcsD`, so a shrinking source set cannot leave a stale member. |
| Every generated stub saved the second C argument (`x1`/`%rsi`) instead of the first, so `close`, `brk_`, `pwrite` and friends received garbage; the same run faulted inside `malloc`. | `tools/gen_syscalls` now saves `x0`/`%rdi` (the C ABI's first argument) and the checked-in stubs are regenerated.  A regression test pins the first-argument register. |
| APEX's stdio flush calls `writev(fd, {NULL,0}, ...)`; r9's zero-length `UserSlice` rejected the null pointer and panicked the kernel in `usermem.rs`. | `writev`/`readv` in `runtime/apex_r9_runtime.c` skip zero-length iovecs, so an empty flush never reaches the kernel. |

No kernel, `port/`, architecture-tree or manifest change was needed.
The live proof is the gate's serial capture: both programs print their
markers (`apex-c: alloc ok` … `failures=0`,
`apex-cpp: raii ok` … `failures=0`) and each exits with an empty wait
message.

## Invariants

* APEX never calls `mmap`.  The heap is `brk_`/`sbrk`; large objects use
  r9's `segattach`/`segdetach`/`segfree` with the five-argument ABI.
* APEX objects are never linked into the same binary as classic Harvey
  APE objects.  The two C runtimes stay segregated (`IG-D06`).
* This directory does not edit or depend on r9's kernel crates, the root
  `flake.nix`, `Cargo.toml`, `port/`, `x86_64/`, `aarch64/`,
  `sys/src/libstd_r9/`, or `xtask/`.
