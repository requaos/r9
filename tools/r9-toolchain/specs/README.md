# Self-hosting target specs and linker audit

Phase 15 prep for `SELF-01`, `SELF-02` and `SELF-04`.  This directory pins
the two target descriptions a native `rustc` needs and records the link
contract `rust-lld` and r9's loader already share.  It does not build
`rustc` or `rust-lld`; it fixes the facts those binaries must preserve.

The read-only sources this audit is taken from:

* `sys/src/libstd_r9/targets/{x86_64,aarch64}-unknown-r9.json` — the
  cross-compile targets `cargo xtask std` uses today.
* `sys/src/libstd_r9/ld/{x86_64,aarch64}-r9-user.ld` — the user link
  layouts `libstd_r9` binaries are linked with.
* `vendor/apex/{Makefile,flake.nix,ld/,runtime/,tests/}` — the landed
  APEX C/C++ runtime and its Clang + `ld.lld` cross-build.
* `port/src/elf.rs` and `port/src/image.rs` — the kernel's complete ELF64
  reader and image validator (STD-K06).
* `x86_64/src/exec.rs` and `aarch64/src/exec.rs` — `USTACKTOP` and
  `USTKSIZE`, which define `USTOP`.

## Pinned specs

| File | Target triple | Use |
| --- | --- | --- |
| `x86_64-unknown-r9.json` | `x86_64-unknown-r9` | native `rustc` + `rust-lld` on r9, x86_64 |
| `aarch64-unknown-r9.json` | `aarch64-unknown-r9` | native `rustc` + `rust-lld` on r9, aarch64 |

Both are accepted by the pinned nightly (`rustc 1.95.0-nightly`,
2026-01-29).  Check one without building anything:

```sh
rustc -Z unstable-options --print target-spec-json \
  --target tools/r9-toolchain/specs/x86_64-unknown-r9.json
```

### Required properties

| Property | x86_64 | aarch64 | Why it is pinned |
| --- | --- | --- | --- |
| `llvm-target` | `x86_64-unknown-none-elf` | `aarch64-unknown-none` | LLVM's target; the `none` side is the ABI, not the r9 OS name |
| `os` | `r9` | `r9` | `libstd_r9` selects its PAL with `cfg(target_os = "r9")`; `none` would select a different `std` |
| `arch` | `x86_64` | `aarch64` | rustc target family |
| `target-endian` | `little` | `little` | kernel contract: `EI_DATA == ELFDATA2LSB` |
| `target-pointer-width` | `64` | `64` | ELF64 |
| `target-c-int-width` | `32` | `32` | C ABI used by APEX and by r9's syscall payloads |
| `data-layout` | `e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128` | `e-m:e-p270:32:32-p271:32:32-p272:64:64-i8:8:32-i16:16:32-i64:64-i128:128-n32:64-S128-Fn32` | same layouts as the landed `libstd_r9` targets |
| `linker-flavor` | `gnu-lld` | `gnu-lld` | canonical rustc name for a direct LLD link; `ld.lld` is the legacy spelling and normalizes to this |
| `linker` | `rust-lld` | `rust-lld` | no host `cc`, no system linker, no libc driver |
| `relocation-model` | `static` | `static` | no PIC/PIE; the kernel accepts `ET_EXEC`, never `ET_DYN` |
| `panic-strategy` | `abort` | `abort` | no unwinder in the image |
| `crt-static-default` | `true` | `true` | native builds must not ask for a dynamic CRT |
| `crt-static-respected` | `true` | `true` | rustc requires this when `crt-static-default` is true |
| `executables` | `true` | `true` | rustc may link an executable, not only an object |
| `has-thread-local` | `false` | `false` | no `PT_TLS`; the kernel refuses it by name |
| `disable-redzone` | `true` | `true` | see below |
| `pre-link-args.gnu-lld` | `-nostdlib` | `-nostdlib` | no startup object or libc from the host |
| `post-link-args.gnu-lld` | `-zmax-page-size=4096`, `-znoexecstack` | same | four-KiB page congruence and a non-executable stack note |
| `features` | `+mmx,+sse,+sse2,+fxsr` | `+strict-align,+neon` | same ISA floors as the landed targets |

`os` is `"r9"`, not `"none"`, on both targets.  rustc accepts `"none"`,
but `libstd_r9`'s PAL and the overlay's arms are selected by
`cfg(target_os = "r9")`; `"none"` would choose a different `std` and
break the syscall floor.  The LLVM-side `none` is visible in
`llvm-target` (`*-unknown-none`), not in rustc's `os`.

`disable-redzone` is conservative on both.  x86_64 has a 128-byte red
zone below `%rsp`; r9's trap entry runs on the kernel stack, but the
native toolchain must not assume that every future notes path or
stack-switch does.  APEX's Clang build already uses `-mno-red-zone`, so
the Rust and C sides agree.  AArch64 has no red zone; the field is pinned
to mirror `aarch64-unknown-none` and to keep the two specs symmetric.

The alignment rule is two-part: the target asks LLD for 4096-byte pages,
and the link script starts each permission on its own page.  The kernel
checks `p_vaddr % 4096 == p_offset % 4096` for every read-only load; the
checker applies the same congruence to writable loads as a toolchain
conformance rule.

## Gap table: cross-compile target → self-hosting spec

The landed targets are correct for a host cross-build.  Moving the same
build onto r9 changes the invocation and pins defaults that the host
build could leave implicit.

| Property or fact | `sys/src/libstd_r9/targets/` | `tools/r9-toolchain/specs/` | Change and reason |
| --- | --- | --- | --- |
| `linker-flavor` | `ld.lld` | `gnu-lld` | rustc normalizes `ld.lld` to `gnu-lld`; pin the canonical name for a direct LLD link |
| `pre-link-args` key | `ld.lld` | `gnu-lld` | follows the flavor spelling; the argument (`-nostdlib`) is unchanged |
| `post-link-args` | absent; `xtask` passes `-zmax-page-size=4096` to aarch64 only | both arches, `-zmax-page-size=4096` and `-znoexecstack` | a native build has no `xtask` command line to add it; the target must carry the page size and stack note itself |
| `crt-static-default` | absent | `true` | explicit, so a native `rustc` cannot fall back to a dynamic CRT |
| `crt-static-respected` | absent | `true` | required by rustc when the default above is stated |
| `disable-redzone` | absent (x86_64 default: enabled) | `true` | match APEX's `-mno-red-zone`; mirror `x86_64-unknown-none` |
| `target-endian`, `target-c-int-width`, `executables` | implicit defaults | stated | a pinned spec should not depend on rustc's defaults |
| `has-thread-local` | `false` | `false` | unchanged; still no `PT_TLS` |
| `os` | `r9` | `r9` | unchanged; `none` is deliberately not used |
| `llvm-target`, `data-layout`, widths, features | present | identical | unchanged |
| Target JSON location | source tree, passed with `--target <path>` | installed beside the native toolchain or passed by path | a native self-hosting rustc must find the spec without the source checkout; the harness keeps the canonical copy here |
| `rust-src` and overlay | host nightly's `rust-src` plus `std_overlay.rs` | same overlay, applied on r9 | the native rustc still builds `std` from an overlay; the target spec cannot remove that step |
| Link script | `sys/src/libstd_r9/ld/<arch>-r9-user.ld` | same scripts; not duplicated here | the target JSON cannot name `-T`; the native driver must carry the script or install it into the sysroot |
| Compiler driver | host `cargo` + `cargo xtask std` | native `cargo` + rustc | `rust-lld` is still rustc's linker; no `cc` appears |
| C/C++ compiler | host Clang + `ld.lld` against `vendor/apex` | native Clang + `ld.lld` against `vendor/apex/libapex.a` | same freestanding flags; the C runtime is not the Rust one |

The self-hosting spec is not a new ABI.  It is the landed ABI with the
linker contract made explicit so a native build cannot silently acquire a
host default (a 64 KiB page size, an executable stack note, a dynamic CRT,
or a red zone).

## Linker audit

### `rust-lld` and the link scripts

`rustc` invokes `rust-lld` directly because `linker-flavor` is `gnu-lld`
and `linker` is `rust-lld`.  The pre-link `-nostdlib` keeps the host's
CRT and libc out.  The linker script supplies everything the kernel
reads:

* `ENTRY(_start)` and a `.entry` section holding `.text._start` first.
* `.text`, then `.rodata` and `.data`, each after `ALIGN(0x1000)`.
* `.bss (NOLOAD)` with `_end` at its 16-byte-aligned end; the heap starts
  at the page after the whole image.
* `/DISCARD/` for `.interp`, `.dynsym`, `.dynstr`, `.dynamic`, GOT, PLT,
  relocations, init/fini arrays, `.eh_frame` and `.comment`.
* `.symtab`/`.strtab` are not named by any load and stay in the file for
  `cargo xtask symbolize` and for the runtime-mixing audit.

The x86_64 image starts at `0x200000`; the aarch64 image starts at
`0x10000`.  AArch64 `xtask` currently adds `-zmax-page-size=4096` because
LLD's default page size there is larger; the self-hosting spec carries
that flag on both architectures so the layout does not depend on the
driver.

### `USTOP`

The kernel refuses any load whose end is above `USTACKTOP - USTKSIZE`:

| Machine | `USTACKTOP` | `USTKSIZE` | `USTOP` (exclusive) |
| --- | --- | --- | --- |
| x86_64 | `0x0000_7fff_ffff_f000` | 16 MiB | `0x0000_7fff_feff_f000` |
| aarch64 | `0x0000_8000_0000_0000` | 16 MiB | `0x0000_7fff_ff00_0000` |

`vendor/apex/tests/check_elf.sh` uses `0x0000_8000_0000_0000` for both
machines.  That is the aarch64 `USTACKTOP`, not either `USTOP`: it is
16 MiB looser on aarch64 and 16 MiB + 4 KiB looser on x86_64.  Real
images sit far below either bound, but `r9-elfcheck` applies the kernel's
exact per-machine value.

### Program-header rules enforced by `port::elf`

* `EI_CLASS == ELFCLASS64`, `EI_DATA == ELFDATA2LSB`, `EI_VERSION == 1`,
  `e_version == 1`.
* `e_type == ET_EXEC`; `ET_DYN` is refused by name.
* `e_machine` is 62 (`EM_X86_64`) or 183 (`EM_AARCH64`).
* At most 64 program headers; each at least 56 bytes; the table inside
  the file.
* No `PT_INTERP`, `PT_DYNAMIC` or `PT_TLS` anywhere in the table.
* Every `PT_LOAD`: non-empty, `p_filesz <= p_memsz`, not `PF_W|PF_X`,
  `p_vaddr % 4096 == p_offset % 4096`, file bytes inside the image, end
  at or below `USTOP`, and at most 16 loads.
* Loads never overlap; a shared page must hold one run of the image; two
  read-only loads may not map one page of the image at two addresses.
* A writable load, or a read-only load not starting on a page, must end
  at or below 16 TiB (`PRIVATE_KEY_LIMIT`), because such a page is keyed
  by its address.
* `e_entry` lies inside an executable `PT_LOAD`.

`r9-elfcheck` mirrors those rules and adds the toolchain conformance
checks above: all loads (not only read-only ones) must satisfy the page
congruence, and a binary carrying both runtime marker sets is refused.

### APEX C/C++ link contract

`vendor/apex/Makefile` builds with:

```
clang --target={x86_64-unknown-none-elf,aarch64-unknown-none} \
  -O2 -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie \
  -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc
ld.lld -m {elf_x86_64,aarch64elf} -static -no-pie --build-id=none \
  -z max-page-size=4096 -z noexecstack -T ld/<arch>-r9-user.ld
```

x86_64 adds `-mno-red-zone`.  The APEX link scripts follow the same
one-load-per-permission shape as `libstd_r9/ld/`, with one deliberate
difference: APEX keeps `.data.rel.ro` in `.data`, while the Rust script
discards it.  A binary uses one script and one runtime; the difference is
not a mixing rule, but it is why the two layouts stay separate files.

`vendor/apex/tests/check_elf.sh` additionally requires zero undefined
symbols.  The kernel does not read symbols, so `r9-elfcheck` does not
make that a loader rule; the APEX script remains the archive-level gate.

## The no-mixing rule (`SELF-04` / `SELF-05`)

There are three runtime families in the Phase 15 tree, and a binary may
carry only one:

| Family | Objects | Marker symbols used by `r9-elfcheck` |
| --- | --- | --- |
| APEX | `vendor/apex/libapex.a`, `runtime/crt0_*.S`, generated `r9_*` syscall stubs, `runtime/apex_cxx.cpp`, compiler-rt quad helpers | `r9_bind`, `r9_seek`, `r9_segattach` |
| Classic APE | Harvey `6c`/`6a`/`6l` output linked with classic APE | `_main`, `_argc`, `_argv`, `_envp`, `_systrap` |
| Rust `libstd_r9` | `std` overlay plus `panic_abort`; not a C runtime | none of the above (Rust's `_start` is not an APEX or APE marker) |

The APEX markers are deliberately only the `r9_*` seam.  Classic APE's
library also supplies `convM2D`/`convD2M`, and `_exits` is a Plan 9 libc
symbol, so those names would make a classic binary look like APEX.  The
classic marker that matters is `_main`, the startup symbol `6l` leaves
undefined so the APE library's startup object is pulled in.

**APEX and classic APE are never linked into one binary.**  They define
overlapping libc surfaces (`malloc`, `free`, `errno`, `strerror`, stdio,
startup and exit paths) with different internal layouts.  A static
archive is extracted lazily, so a mixed link often succeeds and silently
binds one runtime's object to the other's caller; duplicate-symbol
diagnostics are not a reliable guard.  The rule is a property of the
whole binary, not of an archive.

The Rust `std` runtime is a third family.  It does not link APEX or APE
objects, and neither C runtime links Rust `std`.  A future ABI bridge
would need its own spec and is outside this harness.

`r9-elfcheck` scans `.symtab` and `.dynsym` for both marker sets.  A
binary carrying both is an error (`RUNTIME-MIX`) with the marker names in
the message.  A binary with no symbol table gets `SYMS-ABSENT` as a
warning: r9 keeps symbols in shipped user binaries, so a stripped image
has given up the audit.  `--deny-warnings` turns that into a failure.

## Reproduce

From the repo root, inside the root devshell:

```sh
cargo test --manifest-path tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml
cargo clippy --manifest-path tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml --all-targets
sh tools/r9-toolchain/tests/cross_check.sh --build-rhello --build-apex
```

The last command builds `rhello` for both architectures, builds APEX's
C/C++ smoke ELFs in the vendored devshell if asked, and requires every
image to pass with zero warnings.
