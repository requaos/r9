# `tools/r9-toolchain` — Phase 15 self-hosting prep

A host-side harness for the parts of Phase 15 that can be pinned before
`rustc` and `rust-lld` run natively on r9: the two self-hosting target
specs, a static ELF64 checker for the kernel's `STD-K06` contract, and an
end-to-end cross-check over real `libstd_r9` and APEX binaries.

It is deliberately isolated.  Every edit lives under `tools/r9-toolchain/`;
nothing here builds, links into, or modifies the kernel, `port/`, the
architecture trees, `sys/src/libstd_r9/`, `vendor/apex/`, `xtask/`, the
root flake, or the root workspace.

## Contents

```
tools/r9-toolchain/
├── README.md
├── STAGE0-SELFHOST.md             stage-0 self-hosting recipe + upstream checklist
├── scripts/
│   ├── audit_licenses.py            Cargo.lock licence/NOTICE auditor
│   └── check_selfhost_readiness.sh  runnable SELF-01/SELF-02 prerequisite check
├── specs/
│   ├── README.md                  target-spec audit, gap table, linker audit,
│   │                              no-mixing rule
│   ├── x86_64-unknown-r9.json     pinned self-hosting target
│   └── aarch64-unknown-r9.json
├── crates/r9-elfcheck/
│   ├── Cargo.toml                 standalone [workspace], edition 2024
│   ├── src/lib.rs                 #![forbid(unsafe_code)] parser + checks
│   ├── src/main.rs                CLI
│   └── tests/conformance.rs       synthetic valid/malformed ELF64 fixtures
└── tests/
    ├── README.md
    └── cross_check.sh             builds `rhello`/APEX and runs the checker
```

## What is validated

| Area | Source of truth | Where |
| --- | --- | --- |
| Target JSON properties | `sys/src/libstd_r9/targets/` plus rustc target-spec rules | `specs/*.json`, `specs/README.md` |
| Host cross-build → native self-hosting gaps | landed `xtask`/linker invocation | `specs/README.md` gap table |
| `rust-lld` link laid out for the kernel | `sys/src/libstd_r9/ld/` | `specs/README.md` linker audit |
| APEX Clang + `ld.lld` cross-build | `vendor/apex/Makefile`, `vendor/apex/ld/` | `specs/README.md`, `tests/cross_check.sh` |
| Static ELF64 acceptance | `port/src/elf.rs`, `port/src/image.rs` | `crates/r9-elfcheck` |
| APEX vs classic APE segregation | `SELF-04` / `SELF-05`, `IG-D06` | symbol-mixing check, `specs/README.md` |

`r9-elfcheck` enforces:

* `EI_CLASS == ELFCLASS64`, `EI_DATA == ELFDATA2LSB`,
  `EI_VERSION == 1`, `e_version == 1`.
* `e_type == ET_EXEC`; `ET_DYN` is named in the failure.
* `e_machine` is `EM_X86_64` or `EM_AARCH64`.
* No `PT_INTERP`, `PT_DYNAMIC` or `PT_TLS`.
* For every `PT_LOAD`: non-empty, `p_filesz <= p_memsz`, no `PF_W|PF_X`,
  `p_vaddr % 4096 == p_offset % 4096`, file bytes inside the image, end
  at or below the machine's exact `USTOP`, and at most 16 loads.
* Loads do not overlap; a shared page holds one run of the image; two
  read-only loads do not map one page of the image twice.
* A private-keyed page (writable, or a read-only load not starting on a
  page) ends at or below 16 TiB.
* `e_entry` lies inside an executable `PT_LOAD`.
* A binary does not carry both APEX and classic-APE marker symbols.
  Missing symbols are a warning (`SYMS-ABSENT`); `--deny-warnings`
  makes that fatal.

The checker parses the image itself with `std` and no dependencies.  It
has no `unsafe` code and executes no part of the binary.

## Use

From the repo root, in the root devshell:

```sh
cargo test --manifest-path tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml
cargo clippy --manifest-path tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml --all-targets

# check one or more ELFs
tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck \
  target/std/aarch64/rhello.elf

# build real artifacts and require zero warnings
sh tools/r9-toolchain/tests/cross_check.sh --build-rhello --build-apex

# stage-0 SELF-01/SELF-02 prerequisites (target specs, rust-lld,
# libstd_r9, APEX C/C++)
sh tools/r9-toolchain/scripts/check_selfhost_readiness.sh

# licence/NOTICE audit over every Cargo.lock and Cargo.toml in the repo
python3 tools/r9-toolchain/scripts/audit_licenses.py
```

`audit_licenses.py` verifies every published `.crate` archive's sha256
against `Cargo.lock`, records its licence and NOTICE files, refuses an
elected copyleft/MPL-2.0 licence, and checks that
`THIRD_PARTY_LICENSES.md` covers every crate.  `--write` regenerates the
generated inventory block in that file.

`STAGE0-SELFHOST.md` is the recipe those checks support: the pinned
targets, the `rust-lld` link, the Clang/APEX C/C++ link, and the exact
upstream LLVM/rustc host-triple plumbing still needed for a native
compiler.

CLI:

```
r9-elfcheck [--deny-warnings] [--quiet] <ELF>...
```

Exit status is 0 when every image passes (and, with `--deny-warnings`, no
warning was reported), 1 for a contract failure, and 2 for usage or I/O
errors.

## The no-mixing rule in one paragraph

`vendor/apex/libapex.a` and its C++/syscall/CRT objects are one C
runtime; Harvey's `6c`/`6a`/`6l` with classic APE is another.  They are
never linked into the same binary.  They define overlapping libc
surfaces with different internal layouts, and lazy static-archive
extraction means a mixed link can succeed while binding one runtime's
object to the other's caller.  `r9-elfcheck` fails such a binary by
finding both marker sets in `.symtab`/`.dynsym`; the full marker table
and rationale are in `specs/README.md`.

## Scope

This is prep for `SELF-01`, `SELF-02` and `SELF-04`, not `SELF-06`.  It
does not build `rustc`, `rust-lld`, Clang, or a native sysroot.  It does
not add a kernel mapping call, touch `memmap2`, or change the loader.
It proves that the artifacts the existing cross-builds already produce
satisfy the exact static ELF64 contract a native link will have to
satisfy, and it pins the target properties that native link must keep.
