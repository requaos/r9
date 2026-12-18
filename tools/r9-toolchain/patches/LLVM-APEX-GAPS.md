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
| `mmap`, `munmap`, `mprotect`, `msync`, `madvise` | **intentionally absent** | remains absent (no new syscall, APEX invariant); LLVM patch `0002` makes `MemoryBuffer::shouldUseMmap()` return false on `__r9__`, uses the `lseek`+`read` non-mmap path, and stubs `mapped_file_region`/`Memory` mapped-memory APIs with `function_not_supported` |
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
