# Self-Hosting Prep Roadmap (`SELF-01`, `SELF-02`, `SELF-04`, `SELF-06`)

This roadmap records the concrete remaining work to build Rust natively on `r9` and for `r9` to compile its own kernel and userland (`SELF-06`), building on the landed foundation (`STD-K06` static ELF64 loader, `libstd_r9`, `vendor/apex` `SELF-03`, carried bootstrap `SELF-05`, growable `FdGroup`, `tools/r9-toolchain/STAGE0-SELFHOST.md`) and the in-flight storage & packaging tracks (`docs/storage-root/`, `docs/r9pkgs/`).

---

## Stage P0: Kernel & `libstd_r9` Compiler-Readiness Fixes
Small, targeted prerequisites that `rhello` never hits but `rustc`, `rust-lld`, `cargo`, and `r9-git` hit immediately:
1. **Lift `exec` argv limits (`{aarch64,x86_64}/src/syscall.rs`):** Raise current `argc <= 32` / `MAX_EXEC_ARG_LEN = 128` to compiler-grade bounds (`>= 4 KiB` per arg, `>= 256 KiB` total argv, `>= 1024` args) so `cargo` -> `rustc` -> `rust-lld` flag lists succeed without truncation.
2. **`libstd_r9` `/bin/` resolution:** Teach `std::process::Command::new(prog)` to resolve bare program names via `/bin/<prog>` (Plan 9's union-bound bin) when `prog` contains no `/`.
3. **Large thread stacks & compiler memory soak:** Verify `std::thread::Builder::stack_size(8..16 MiB)` (for `rustc`'s deep AST/MIR recursion) and multi-GiB `segattach` + Tier-2 `#c/swap` stability under a multi-threaded allocation/pipe/fork stress probe.
4. **Pure-Rust Git (`r9-git`, `docs/r9pkgs/wave-1g-app-r9-git.md`):** Build `r9-git` over `gix-*` (zero `libgit2`, zero `mmap` via 64 KiB-paged LRU `pread` pack reader, strict geometric packfile maintenance keeping base packs `QTIMMUTABLE` on Fossil/Venti while working trees stay `QTLEASED`) and ship it in `r9pkgs` as `/bin/git` + `/bin/r9-git`.

## Stage P1: Native Linker (`SELF-02`) — `rust-lld` Over `vendor/apex/`
* Cross-build `libc++` / `libc++abi` / `compiler-rt` + minimal `llvm/lib/Support` (`Triple.cpp` `*-unknown-r9` + non-`mmap` `MemoryBuffer` whole-file read) over `vendor/apex/`.
* Cross-build `rust-lld` (ELF driver) for `aarch64-unknown-r9` and `x86_64-unknown-r9`, package via `r9pkgs` (`pkgs.rust-lld`).
* **Gate:** `rust-lld` runs natively on `r9` (on persistent Fossil `#S`), links a `.o` into a static ELF64 passing `r9-elfcheck --deny-warnings`, and executes cleanly.

## Stage P2: Fast Pure-Rust `rustc` Proof (`SELF-01` Stage-0B via `cg_clif`) + Pipe Proc-Macros
* Register `x86_64-unknown-r9` and `aarch64-unknown-r9` as **host** triples in our pinned `rust-lang/rust` fork (`rustc_target`, `src/bootstrap`, integrated `libstd_r9` PAL in `library/std`).
* Enable whole-file read fallback for `memmap2` (`rustc_metadata` / `rustc_data_structures`) — zero `mmap` syscall.
* **Out-of-process `#|` pipe proc-macro server:** Compile proc-macro crates (`zerocopy-derive`, `bitstruct`, `serde_derive`, `clap_derive`, etc.) as static ELF64 executables speaking `proc_macro_srv` over stdin/stdout pipes so `rustc` never needs `dlopen()` or `.so` libraries!
* Cross-build `rustc` with **`rustc_codegen_cranelift` (`cg_clif`)** first (100% pure Rust, low RAM, fast in QEMU) + `rust-lld`, install into Venti-backed `r9pkgs` (`pkgs.rustc`).
* **Gate:** Native `rustc` + `rust-lld` compiles `rhello` and a proc-macro test crate on `r9`, passes `r9-elfcheck`, and runs cleanly.

## Stage P3: Full Native LLVM, `clang` & `rustc_codegen_llvm` (`SELF-04`)
* Complete the `vendor/apex/` C++/LLVM platform port and cross-build full `clang`/`clang++` + `rustc_codegen_llvm` for `aarch64-unknown-r9` and `x86_64-unknown-r9`.
* Package via `r9pkgs` (`pkgs.clang`, `pkgs.rustc-llvm`), enabling full `-O2`/`-O3` release builds and native C/C++ builds on `r9`.

## Stage P4: Native Build Driver (`cargo` Without `libgit2`/`curl`/`openssl`)
* Build offline-first `cargo` (using `gix` / `r9-git` instead of `libgit2`, zero `libcurl`/`openssl`, reading vendored crates from `/sys/src/r9/vendor/` or Venti-backed `r9pkgs` source trees; later wiring `webfs` `/mnt/web` for remote fetches).

## Stage P5: True Self-Hosting Gates (`SELF-06`)
1. **Stage 1 (`r9` builds `r9`):** Boot `r9` on Fossil+Venti (`STOR-13`) with `r9-src` + `pkgs.{rustc,rust-lld,cargo,r9-git}` -> compile the `r9` kernel (`aarch64` & `x86_64`) + core userland (`boot`, `init`, `rc`, `rio`, `fossilsrv`) natively inside `r9` -> boot the self-compiled kernel + Fossil image to `rio`!
2. **Stage 2 (`rustc` builds `rustc`):** Native `rustc` on `r9` compiles `rustc` itself on `r9`, confirming reproducible Stage-1 == Stage-2 artifacts.
