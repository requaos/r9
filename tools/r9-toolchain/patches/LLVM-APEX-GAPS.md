# LLVM/LLD ↔ APEX symbol gap audit

This audit is the concrete symbol floor a Stage-0 `rust-lld` (LLVM
`lib/Support` + `lld/ELF`) needs from `vendor/apex/libapex.a`, and what
`vendor/apex` now supplies.  It was taken from `vendor/apex` at the
repository commit and from `llvm/lib/Support/Unix/{Unix.h,Path.inc,
Memory.inc,Process.inc,Signals.inc}` of the pinned LLVM tree
(`rust-lang/llvm-project` `41256ab128f2af613b4a16771cda6baa36b55f45`,
LLD/LLVM 22.1.0).  No new syscall is added anywhere; every new APEX
wrapper is layered on an existing r9 syscall or an existing APEX
primitive.

## Audit before the shim patch

`llvm-nm -g --defined-only vendor/apex/build/<arch>/libapex.a` at the
pre-patch tree showed the following.  `__open`, `__read`, `__write`,
`__close`, `__stat_ap`, `__fstat`, `lseek`, `isatty`, `sysconf`,
`getpid`, `pread`, `pwrite`, `lstat`, and `gettimeofday` were already
present; the gaps were the POSIX names and wrappers below.

| Required by LLVM / LLD | Pre-patch state in APEX | Post-patch state |
| --- | --- | --- |
| `pthread_mutex_{init,destroy,lock,trylock,timedlock,unlock}`, `pthread_mutexattr_*` | missing | `include/pthread.h` + `runtime/apex_r9_posix.c`: single-threaded, recursion-aware mutex; no thread creation |
| `pthread_once` | missing | same: `pthread_once_t` + `pthread_once` |
| `pthread_key_{create,delete}`, `pthread_{get,set}specific` | missing | same: 128 static key slots (`PTHREAD_KEYS_MAX`), single implicit thread |
| `pthread_self`, `pthread_equal` | missing | same: one implicit thread (`pthread_t` 1) |
| `pthread_create` / `pthread_attr_*` | missing, intentionally | **not added**; build with `-DLLVM_ENABLE_THREADS=OFF` (stage 0 is single-threaded; `llvm/lib/Support/Unix/Threading.inc` is compiled out) |
| `pread`, `pwrite` | present as raw 4-argument r9 wire stubs (`long pread(long fd, void*, long, long)`) | left as wire stubs; **not** POSIX-semantic (no `_fdinfo` check / errno). LLVM patch `0002` routes `readNativeFileSlice()` on `__r9__` to `lseek` + `read` instead of `pread`; APEX `__read`/`__write`/`lseek` provide streaming + positioned I/O |
| `stat`, `fstat`, `lstat` | `stat`/`fstat` are raw 3-argument wire stubs; POSIX calls are `__stat_ap`/`__fstat` via APEX `<sys/stat.h>` macros; `lstat` exists | unchanged split; added `S_ISLNK` under `_BSD_EXTENSION` and `fchmod` declaration. LLVM `0002` avoids taking the address of `::stat` (`Path.inc` `status()`), which would name the raw stub, and calls `__stat_ap`/`lstat` directly |
| `clock_gettime`, `clock_getres` | missing (only `clock()`, `time()`, `gettimeofday()`) | added in `apex_r9_posix.c` using existing `NSEC(53)` (`nsec()`); supports REALTIME/MONOTONIC/RAW/COARSE/BOOTTIME, resolves 1 ns |
| `isatty` | present; checks `_fdinfo[fd].flags & FD_ISTTY` | unchanged; note the r9 runtime initialises fds 0–2 as open but not `FD_ISTTY`, so `isatty()` returns 0 until APEX sets the flag.  Non-fatal (LLVM only uses it for console/colour detection) |
| `sysconf` | present for `_SC_ARG_MAX` … `_SC_LOGIN_NAME_MAX` | added `_SC_PAGESIZE` (= `_SC_PAGE_SIZE`), `_SC_NPROCESSORS_{ONLN,CONF}` (1), `_SC_PHYS_PAGES`/`_SC_AVPHYS_PAGES` (-1), `_SC_GETPW_R_SIZE_MAX` (1024), `_SC_IOV_MAX`; also `getpagesize()` (4096) |
| `getpid` | present (`#c/pid` via `__sys_open`/`__sys_read`/`__sys_close`) | unchanged; works on live r9 |
| `realpath` | missing | added via `open` + `fd2path` + `close`; `resolved_path == NULL` allocates `PATH_MAX` (4096) and caller frees |
| `getrusage` | missing | added: zeroed `struct rusage`, accepts `RUSAGE_SELF`/`RUSAGE_CHILDREN` (used by `Unix/Process.inc` `getRUsageTimes`) |
| `getrlimit`, `setrlimit` | missing (`struct rlimit`/`RLIMIT_*` also absent) | added `rlim_t`, `struct rlimit`, `RLIMIT_*`, `RLIM_INFINITY` in `<sys/resource.h>`; `getrlimit` returns infinity, `setrlimit` accepts (no-op) |
| `getpwuid_r`, `getpwnam_r` | missing (only non-`_r` lookups) | added wrappers around `getpwuid`/`getpwnam` for `Path.inc` tilde expansion / `home_directory` |
| `strsignal` | missing | added with a local signal-name switch (for `Unix/Program.inc`; does not pull `signal.o`'s Plan 9 note seam) |
| `fchown` | missing | added returning `-1`/`ENOSYS` so `Path.inc` `changeFileOwnership` compiles; `fchmod` already exists in APEX and now has a header declaration |
| `struct winsize` / `TIOCGWINSZ` | missing (`<sys/ioctl.h>` only declares `FIONREAD`) | added to `<sys/ioctl.h>`; `ioctl()` still returns `ENOTTY` |
| `mmap`, `munmap`, `mprotect`, `msync`, `madvise` | **intentionally absent** | remains absent (no new syscall, APEX invariant); LLVM patch `0002` makes `MemoryBuffer::shouldUseMmap()` return false on `__r9__`, uses the `lseek`+`read` non-mmap path, stubs `mapped_file_region` with `function_not_supported`, and backs `Memory::allocateMappedMemory`/`releaseMappedMemory` with the APEX heap so LLD `FileOutputBuffer`'s in-memory fallback writes output without mmap |
| non-`mmap` `MemoryBuffer` primitives | `open`/`read`/`close`/`stat`/`fstat` available through APEX `__*` macros; `lseek` direct | covered by `__open`/`__read`/`__close`/`__stat_ap`/`__fstat`/`lseek`; `Path.inc` uses `lseek` + `read` on r9 (no raw `pread`), and `MemoryBuffer::getOpenFile` uses the non-mmap `WritableMemoryBuffer` + `readNativeFileSlice` loop |

### Deliberately not provided (handled by the LLVM patch or left for later)

* `pthread_create`, `pthread_attr_*`, `pthread_join`, `pthread_detach`,
  `sched_getaffinity`, `sched_yield`: no threads on r9 stage-0;
  `-DLLVM_ENABLE_THREADS=OFF` excludes `Unix/Threading.inc`.
* `dlopen`/`dladdr`/`dlinfo`: no dynamic loader; LLVM `0002` guards
  `<dlfcn.h>`, and CMake must configure `HAVE_DLOPEN=0` (LLVM plugins
  off).  `Path.inc` `getMainExecutable()` returns `argv[0]` on r9.
* POSIX `siginfo_t`/`SA_SIGINFO`/`sigaltstack`: APEX delivers Plan 9
  notes, not Linux `siginfo_t`; LLVM `0002` makes `RegisterHandlers()`
  a no-op on `__r9__` and compiles the signal handler without
  `siginfo_t`.  Crash backtraces are disabled in stage 0.
* `statvfs`/`statfs`: no r9 syscall; LLVM `0002` provides an
  `ENOSYS` stub so `disk_space()`/`is_local()` compile and fail
  cleanly.
* `futimens`/`futimes`, `fchown`: not needed by LLD; CMake leaves
  `HAVE_FUTIMENS`/`HAVE_FUTIMES` off and `setLastAccessAndModificationTime`
  returns `function_not_supported`.  `fchown` is an `ENOSYS` stub.
* `posix_memalign`/aligned C++17 allocator, libc++/libc++abi, C++17
  standard headers: **not part of APEX**.  LLVM/LLD need a r9 C++17
  standard library (separate port); APEX supplies the C/POSIX floor and
  the C++ ABI floor (`new`/`delete`, pure virtual).  `R9_CXX_INCLUDE` /
  `R9_CXX_LIB` are the build script hooks for that sysroot.
* `pread`/`pwrite` POSIX wrappers: intentionally left as the raw r9
  wire symbols because `tests/check_symbols.sh` and APEX's Plan 9
  internals (`__sys_read`/`__sys_write`) link those names.  Any new
  code that needs POSIX positional I/O must either use
  `lseek` + `read`/`write` (what LLVM `0002` does) or request a
  separate `__pread` wrapper in a follow-up.

## Verification of the APEX floor

From the repository root, with the APEX archive built:

```sh
nix develop ./vendor/apex -c sh -c '
  for arch in x86_64 aarch64; do
    llvm-nm -g --defined-only build/$arch/libapex.a |
      awk "NF >= 2 { print \$NF }" | sort -u > /tmp/apex-$arch.syms
    for sym in clock_gettime clock_getres getpagesize realpath getrusage \
      getrlimit setrlimit getpwuid_r getpwnam_r strsignal fchown \
      pthread_mutex_init pthread_mutex_lock pthread_mutex_unlock \
      pthread_once pthread_key_create pthread_key_delete \
      pthread_getspecific pthread_setspecific; do
      grep -qx "$sym" /tmp/apex-$arch.syms || { echo "missing $sym ($arch)"; exit 1; }
    done
    ! grep -qx mmap /tmp/apex-$arch.syms || { echo "unexpected mmap ($arch)"; exit 1; }
  done
  echo "APEX LLVM/Support floor OK"'
```

The new runtime smoke in `vendor/apex/tests/apex_c_smoke.c` is built and
ELF-checked for both architectures by `make check` (`vendor/apex`'s
`check_symbols.sh` requires the LLVM-floor subset of the new symbols),
and then runs on live r9 through `gates/apex/apex-smoke-a64.sh`.

## P1B real-build additions (Stage-0 live rust-lld)

The first complete cross-build of the pinned LLVM/LLD tree exposed a
larger header/runtime surface than the initial symbol audit.  These are
now in `vendor/apex` (still zero new syscalls, zero `mmap`, and no
`pthread_create`; stage-0 stays single-threaded):

* **libc++ threading without threads** — `include/__external_threading`
  implements libc++'s external thread API over the single-threaded APEX
  pthread mutex/once/TLS floor; condition variables are no-ops and
  `__libcpp_thread_create` returns `ENOSYS`.  `build_stage0_cxx.sh`
  builds libc++ with `LIBCXX_ENABLE_THREADS=ON`,
  `LIBCXX_HAS_EXTERNAL_THREAD_API=ON`, `LIBCXX_ENABLE_LOCALIZATION=ON`,
  `LIBCXX_ENABLE_RANDOM_DEVICE=ON` and
  `LIBCXX_EXTRA_SITE_DEFINES=_LIBCPP_PROVIDES_DEFAULT_RUNE_TABLE`, so
  libc++ headers (`std::mutex`, `std::condition_variable`, streams) are
  usable by LLVM headers even with `LLVM_ENABLE_THREADS=OFF`.
* **C-locale-only floor** — `newlocale`/`duplocale`/`freelocale`/
  `uselocale`, `strtof_l`/`strtod_l`/`strtold_l`, `strcoll_l`/
  `strxfrm_l`, `toupper_l`/`tolower_l`, `strftime_l`, `wcsxfrm_l`,
  `mbsnrtowcs` and `wcsnrtombs` backed by the existing C-locale
  functions (no locale data files).
* **Math/process/header floor** — `sqrt`/`sqrtf`, `abs`, `round`/
  `roundf`, `logb`, `log1p`/`log1pf`, `rint`/`rintf`, `log2`/`log2f`/
  `log2l`, `usleep` (via existing `sleep` ms), `getsid`/`gethostname`,
  `inttypes.h` `PRI*` macros, explicit 64-bit `stdint.h` constants,
  `machine/endian.h`, `_POSIX_TIMERS`/`_POSIX_MONOTONIC_CLOCK`,
  `S_ISSOCK`, POSIX `sa_handler(void (*)(int))`, and `noreturn`/`_l`
  declarations in `stdlib.h`.
* **C++ compatibility** — C++ `__asm__` label declarations for
  `open`, `stat`/`fstat`, `chdir`, `pipe`, `dup`, `close`, `read`,
  `write` so C++ translation units call POSIX names without C macro
  collisions; `setjmp`/`longjmp`/`sigsetjmp`/`siglongjmp` in
  `runtime/setjmp_{aarch64,x86_64}.S` with 24-word buffers;
  `__cxa_atexit`/`__cxa_thread_atexit` and weak `std::nothrow` in
  `runtime/apex_cxx.cpp`; Plan 9 compat shims (`_finishing`, `_sessleader`, `_finish`, `_ultoa`, `_notetramp`) in
  `runtime/apex_r9_runtime.c`.  APEX's `crt0` and linker scripts now
  retain `.init_array` in `.data`, seed global `environ` from the
  kernel envp slot, and execute constructors before `main` (needed for
  LLVM/LLD global objects and `getenv`; still 3 LOADs).
* **LLVM/LLD build fixes** — all captured in regenerated
  `llvm/0002-support-r9-no-mmap.patch`, including:
  `--gc-sections` in the APEX link wrapper; `-D__r9__=1` in the
  wrapper because host clang 21.1.8 does not predefine it for
  `*-unknown-none-elf`; CMake `Generic` + `CMAKE_SYSTEM_PROCESSOR` +
  `LLVM_ON_UNIX=1`; `LLVM_ENABLE_PIC=OFF` so `-fPIC` does not override
  `-fno-pic` and emit GOT relocations that APEX's linker script discards
  (the first live run faulted in `PrettyStackTraceEntry` loading a
  discarded GOT slot at `0x2f0`); `HAVE_LIBPTHREAD=0`/`HAVE_LIBDL=0`/`HAVE_LIBRT=0`;
  `lld/Common/Memory.h` `thread_local` allocator made `static` on r9
  (removes PT_TLS); `Memory.inc` heap-backed mapped-memory fallback so
  `FileOutputBuffer::create`/`InMemoryBuffer::commit` work with no
  `mmap`; `R9_STAGE0=ON` ELF-only driver with lldCommon
  CodeGen/Target linkage and LTO/bitcode stubs; `extern "C" main` in
  `llvm-driver-template.cpp.in`; Support shims for `ExitCodes`
  (`EX_IOERR`), `CrashRecoveryContext`, BLAKE3/xxhash, Mustache, raw
  streams/socket, `Host.cpp`, and Mach-O `mman` include.
* **Size / ELF contract** — the resulting aarch64 `rust-lld` is
  10,223,552 bytes (10.2 MiB) before stripping, below r9's 16 MiB
  mounted-exec staging cap (`EXEC_STAGE_CAP`), keeps its symbol table
  for `r9-elfcheck --deny-warnings` (0 errors, 0 warnings), has 3
  PT_LOADs and no PT_TLS.  Stage-0 LLD rejects LLVM bitcode/LTO input
  with a clear diagnostic rather than carrying a code generator.

Verification additions: `vendor/apex/tests/check_symbols.sh` now
requires the P1B symbols, `tests/apex_c_smoke.c` exercises `setjmp`/
`longjmp`, math and C-locale calls, and `gates/apex/lld-live-a64.sh`
runs the native `/tmp/rust-lld` on live r9 and executes the linked
`/tmp/linked.elf` twice.

## P3 full LLVM + clang/clang++ build additions (SELF-04)

The Stage-P3 cross-build (`tools/r9-toolchain/scripts/build_stage0_llvm_clang.sh`)
uses `LLVM_TARGETS_TO_BUILD="AArch64;X86"`,
`LLVM_ENABLE_PROJECTS="clang;lld"`, `LLVM_ENABLE_THREADS=OFF`,
`LLVM_ENABLE_EH=OFF`, `LLVM_ENABLE_RTTI=OFF`, `LLVM_ENABLE_PIC=OFF`, zero
mmap and zero new syscalls.  Host-matched `llvm-tblgen`, `clang-tblgen`
and `llvm-config` are built from the pinned tree into
`target/stage0-host-llvm/bin` (LLVM `22.1.0-rc2`).  Building the full
LLVM source surface exposed the following remaining gaps, all closed
without a syscall or mmap:

* **Host-vs-r9 `raw_os_ostream` include** — building host tools from the
  patched tree failed because patch 0002 had removed `#include <ostream>`
  unconditionally; the include is now guarded with `#if !defined(__r9__)`.
* **`lround` and `strpbrk`** — APEX headers declared both but the archive
  did not define them, and the first full clang link failed on
  `clangStaticAnalyzerFrontend`/`clangBasic` (`undefined symbol: lround`,
  `undefined symbol: strpbrk`).  Both are now in
  `runtime/apex_r9_posix.c`: `lround` casts the existing `round`, and
  `strpbrk` is a pure C scan; `tests/check_symbols.sh` requires them and
  `tests/apex_c_smoke.c` exercises them.  No new syscall or mmap.
* **`std::ifstream` in clang** — the Stage-0 libc++ sysroot is built with
  `LIBCXX_ENABLE_FILESYSTEM=OFF`, so its `<fstream>` only forward-declares
  `basic_ifstream`/`basic_ofstream`.  Clang's three file-reading users
  (`CompilerInvocation.cpp` randstruct seed file, `LayoutOverrideSource.cpp`
  record-layout override, and `CrossTU/CrossTranslationUnit.cpp` CTU index)
  now use LLVM's non-mmap `MemoryBuffer::getFile` on `__r9__` in patch
  0002.  This keeps host behavior unchanged and needs no new libc++ or
  APEX surface.
* **`llvm-config` entry point** — like the LLVM driver template,
  `llvm-config.cpp` now exports `extern "C" main` on `__r9__` because the
  APEX CRT enters C `main` directly.
* **ELF-only LLD include edge** — `lld/ELF/Driver.cpp` included
  `llvm/LTO/LTO.h` unguarded, pulling `CodeGenTypes/MachineValueType.h` and
  the `GenVT.inc` tablegen output that the `R9_STAGE0=ON` ELF-only LLD build
  does not generate (the x86_64 script previously worked around this by
  building `vt_gen`).  Patch 0002 guards the include on `__r9__`, so both
  architectures build without CodeGen tables.

Artifacts and ELF contract (all `r9-elfcheck --deny-warnings`: 0 errors,
0 warnings, 3 PT_LOADs, no PT_TLS, no interpreter/dynamic):

* aarch64 `clang`/`clang++`: 117,062,416 bytes (~111.6 MiB), entry
  `0x4550f20`, 3 PT_LOADs.
* x86_64 `clang`/`clang++`: 121,470,688 bytes (~115.8 MiB), entry
  `0x4c9e01c`, 3 PT_LOADs.
* Native `rust-lld`: aarch64 10,163,264 bytes; x86_64 10,243,744 bytes
  (both below the 16 MiB `EXEC_STAGE_CAP` DEV_MNT eager path).
* 73 `libLLVM*.a` archives are installed per architecture under
  `target/stage0-llvm-clang/<arch>/lib/`.

The native clang binaries exceed the 16 MiB mounted-binary (`DEV_MNT`)
`EXEC_STAGE_CAP`, so `gates/apex/clang-live-a64.sh` stages them in the
disposable bootfs (`DEV_ROOT`, demand-paged) rather than `/tmp`; the
small C11/C++17 outputs and objects live on `/tmp` ramfs.  The live gate
runs two consecutive rounds of native `clang` C11 compile, native `clang++`
C++17 STL (`std::vector` + `std::sort`) compile, native `rust-lld` link
against `vendor/apex` + the Stage-0 libc++ sysroot, and execution of both
binaries to clean exit 0.  `gates/apex/clang-live-x64.sh` performs the
symmetric x86_64 ELF checks and records `GATE-VENUE not-linux` because the
q35 GRUB-ISO live leg needs an x86_64-linux host.

Verification additions: `vendor/apex/tests/check_symbols.sh` now
requires `lround` and `strpbrk`, `tests/apex_c_smoke.c` exercises them,
`build_stage0_llvm_clang.sh --host-tools-only` rebuilds the pinned host
tools, and `gates/apex/clang-live-a64.sh` is the live SELF-04 gate.
