# Upstream Backport Implementation Plan (`r9os/r9` -> `requaos/r9`)

**Target Repository:** `requaos/r9` (early 2-CPU SMP, `libstd_r9`, native static ELF64 r9 userland; Plan 9 `a.out` remains for Harvey compatibility)
**Donor Reference:** `r9os/r9` (`main` @ `b9728df`)  
**Scope:** Cherry-pick and adapt three targeted ergonomics and hygiene wins from upstream `r9os/r9` without regressing `requaos/r9` architectural invariants.

---

## 0. Architectural Guardrails & Non-Negotiables

Before touching any module in `requaos/r9`, all three backports must conform to our v3.0 rules:

1. **Strict `unsafe` Containment:** `port/` enforces `#![forbid(unsafe_code)]` on every module except its two audited floors (`globalalloc` and `mcslock`). None of these three features require new `unsafe` blocks in `port/`. Any hardware UART/CSR touch stays in `x86_64/`, `aarch64/`, or `riscv64/` behind `// SAFETY:` comments reconciled in `UNSAFE-AUDIT.md`.
2. **2-CPU SMP Readiness (`-smp 2`):** All locking designs must hold up under real multi-core concurrency on QEMU `q35` (`x86_64`) and `virt` (`aarch64`) without single-CPU assumptions or spin-deadlocks across IRQ boundaries.
3. **No Upstream Drift:** Do **not** replace r9's native ELF64 loader with upstream's (`elftest`), or pull the `#![no_std]` `r9-libc` bump allocator or `R9_USER_BIN` `include_bytes!` kernel embedding. r9 userland is native static ELF64 built via `cargo xtask std` + `rust-lld`; Plan 9 `a.out` remains supported for Harvey binaries.
4. **Verification Discipline:** Follow `RED -> Implement -> 2x GREEN` across `cargo xtask check`, `cargo xtask test`, and `cargo xtask boot-test` (`-smp 2`).

---

## Initiative 1: Whole-Call Split Console Locking (`print!` vs. `iprint!`)

### 1.1 Upstream Context & Problem Statement
Upstream commits (`7e9ca40` and `r9os/r9` `HowItWorks.md`) aligned console output with Plan 9's classic two-tier print discipline:
* Standard `print!` / `println!` hold a thread-context `PRINTLOCK` across the **entire** `core::fmt::write` call so multi-core output never interleaves character-by-character or tears mid-line.
* Interrupt, exception, and panic paths use `iprint!` / `iprintln!`, which mask IRQs, bypass `PRINTLOCK`, and spin-try `IPRINTLOCK` with a bounded ~100 ms timeout (`iprintcanlock` semantics) before printing anyway—ensuring a wedged CPU mid-`println!` can never silence another core's panic report.

As `requaos/r9` brings up Phase 3 2-CPU SMP (`q35 -smp 2`, `virt -smp 2`), per-byte or per-slice UART locking causes unreadable interleaved trap traces and risks self-deadlock if an IRQ or page fault fires while the current core holds the UART lock.

### 1.2 Target Design for `requaos/r9`

#### Lock Hierarchy & Ordering
Maintain strict lock ordering so `UART_LOCK` (or typed `RegBlock` TX FIFO access) is always leaf-most:

```text
Thread Context (IRQs Enabled):
  print! / println!
    ├── Assert !arch::in_irq_or_trap_context() (debug assert / panic tripwire)
    ├── Acquire PRINTLOCK (mcslock::Lock, IRQs remain unmasked)
    └── Format whole fmt::Arguments directly to ConsoleSink -> UART TX

IRQ / Exception / Panic Context (IRQs Masked):
  iprint! / iprintln!
    ├── Save & mask local CPU IRQs (IrqGuard)
    ├── Skip PRINTLOCK completely
    ├── Try-acquire IPRINTLOCK bounded to ~100 ms (via arch timer counter; 1 try if clock unseeded)
    ├── Format whole fmt::Arguments directly to EmergencySink -> UART TX (87 us/char @ 115200 baud; keep <= 1 line)
    └── Release IPRINTLOCK (if acquired) & restore prior IRQ mask
```

#### Landing Sites
* `port/src/console.rs` (new or refactored portable facade, `#![forbid(unsafe_code)]`):
  * Define `ConsoleBackend` trait injected at boot (matching the set-once hook idiom in `devcons.rs` / `devproc.rs`):
    ```rust
    pub trait ConsoleBackend: Send + Sync {
        fn write_byte(&self, b: u8);
        fn write_str_atomic(&self, s: &str) {
            for b in s.bytes() {
                if b == b'\n' {
                    self.write_byte(b'\r');
                }
                self.write_byte(b);
            }
        }
        fn try_delay_us(&self, us: u32) -> bool;
        fn irqs_disabled(&self) -> bool;
    }
    ```
  * Implement `PRINTLOCK` (thread-only MCS lock) and `IPRINTLOCK` (`AtomicBool` bounded test-and-set with ~100 ms fallback).
  * Expose `print!` / `println!` (thread context) and `iprint!` / `iprintln!` (trap, IRQ, scheduler tick, and panic handler context).
* `x86_64/src/uart16550.rs`, `aarch64/src/platform/*/uart*.rs`, `riscv64/src/uart.rs`:
  * Remove any redundant outer `Console` struct wrapper that acquires/releases a spinlock on every `fmt::Write::write_str` sub-slice.
  * Keep hardware register access inside `RegBlock` (`aarch64`) or port I/O helpers (`x86_64`), taking the leaf hardware lock (with IRQs masked) only to grab the register handle or serialize raw FIFO pushes.
* Panic & Trap Handlers (`*/src/trap.rs`, `port/src/panic.rs`):
  * Audit and migrate every `println!` inside `trap.rs`, timer IRQ handlers, `mcslock` tripwires, and `#[panic_handler]` to `iprintln!`.

### 1.3 Hazards to Watch
* **`Display` Re-entrancy Deadlock:** Any `Display` or `Debug` impl that internally calls `print!` while formatting inside `println!` will self-deadlock on `PRINTLOCK`. Document this invariant in `port/src/console.rs` and forbid `print!` inside `Display` implementations.
* **IRQ Latency Budget:** At $115200\text{ baud}$, each byte takes $\approx 87\ \mu\text{s}$ on physical serial hardware (e.g., `raspi3b` / `raspi4b`). Keep `iprintln!` messages in live interrupt handlers under 80 bytes ($\approx 7\text{ ms}$) and reserve multi-line dumps for fatal traps/panics.

### 1.4 Step-by-Step Execution & Verification
1. **RED Pin:** Add a host unit test in `port/src/console_tests.rs` spawning 4 host threads formatting multi-part `Arguments` (`write!(f, "[cpu {}] val={:#x}\n", id, val)`) into a mock `ConsoleBackend` that yields between `write_str` chunks; assert zero line tearing. Add a second test simulating a wedged `IPRINTLOCK` holder and assert a second panic caller breaks through after the bounded retry limit.
2. **Implement:** Land `port/src/console.rs`, wire `x86_64`, `aarch64` (`virt`, `raspi3b`, `raspi4b`), and `riscv64` backends, and switch trap/panic sites to `iprintln!`.
3. **2x GREEN:** Run `cargo xtask check`, `cargo xtask test`, and boot QEMU `-smp 2` on both `q35` and `virt` with concurrent core boot banners asserting clean, non-interleaved lines.

---

## Initiative 2: Fixed-Inline `Proc::text` (`KStr<N>`) & Zero-Heap Process Naming

### 2.1 Upstream Context & Problem Statement
Upstream commits `0e8f768` and `b9728df` refactored `Proc::text` (the process name reported in `/proc/<pid>/status`, `ps`, and trap diagnostics) from heap-backed/ad-hoc storage into an inline fixed-capacity buffer populated via a bounded `kstrcpy` helper.

In `requaos/r9`:
* `port/src/allocator.rs` uses our unsafe-free index/arena QuickFit allocator (`4096 + 1024` header slots). Eliminating small `String` allocations during `sys_exec` and `rfork` avoids unnecessary QuickFit header slot churn and lock contention on hot shell pipelines (`rc` forks heavily).
* Inline storage makes reading `Proc::text` inside `iprintln!` crash/trap dumps completely infallible and allocation-free.
* Because `port/` enforces `#![forbid(unsafe_code)]`, C-style NUL-terminated raw pointer `kstrcpy` is the wrong idiom for `requaos/r9`; instead, we encapsulate a 100% safe, `Copy`, UTF-8-valid (or lossy ASCII/UTF-8) inline buffer type `KStr<const N: usize>`.

### 2.2 Target Design for `requaos/r9`

#### Safe Inline `KStr<N>` Primitive
Place `KStr<const N: usize>` in `ds/src/kstr.rs` (with `#![forbid(unsafe_code)]`) or `port/src/dat.rs`:

```rust
#![forbid(unsafe_code)]

/// Fixed-capacity inline kernel string (replaces Plan 9 C `char text[KNAMELEN]` + `kstrcpy`).
/// Always holds valid UTF-8 in `buf[..len]` so `.as_str()` is zero-cost and safe.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct KStr<const N: usize> {
    buf: [u8; N],
    len: u8, // invariant: (len as usize) <= N and buf[..len] is valid UTF-8
}

/// Plan 9 `KNAMELEN` convention (28 bytes; bump to 32 for 8-byte struct alignment).
pub type ProcText = KStr<32>;
```

#### Key Semantics (`kstrcpy` Equivalent)
* **`kstrcpy(&mut self, src: &str)`:** Copies the longest valid UTF-8 prefix of `src` that fits in `N` bytes (walking back at most 3 bytes on multi-byte UTF-8 char boundaries so `core::str::from_utf8(&self.buf[..len])` never panics or needs `from_utf8_unchecked`), and zeroes trailing bytes `buf[len..]` so `/proc/<pid>/status` wire writers see deterministic padding.
* **`kstrcpy_bytes(&mut self, raw: &[u8])`:** Accepts raw path bytes from `sys_exec` (`usermem` validated slice), strips leading directory components (`basename` extraction: `/amd64/bin/rc` -> `rc`), replaces invalid UTF-8 sequences or control bytes (`< 0x20`) with `'?'`, and stores inline in $O(N)$ stack time with zero heap traffic.

#### Landing Sites
* `ds/src/kstr.rs` (exported via `ds/src/lib.rs` under `#![forbid(unsafe_code)]`):
  * Implement `KStr<N>`, `Default`, `Debug`, `Display`, `AsRef<str>`, `kstrcpy`, `kstrcpy_lossy_basename`.
* `port/src/proc.rs`:
  * Replace `Proc::text` with `pub text: ProcText` (`KStr<32>`).
  * On `Proc::new()` / `init`: initialize to `KStr::from_str_trunc("*init*")` or empty.
  * On `rfork(RFPROC)`: `ProcText` derives `Copy`, so child process inheritance is a trivial 33-byte struct copy with zero allocator calls.
* `port/src/exec.rs` (and `*/src/exec.rs` if arch-split):
  * On successful executable-image validation (Plan 9 `a.out` or native ELF64) during `sys_exec`, update `proc.text.kstrcpy_lossy_basename(path_bytes)` after the point of no return.
* `port/src/devproc.rs`:
  * Update `/proc/<pid>/status` formatting (`StatWriter` / status text formatter, which formats the fixed 28-column Plan 9 process name slot) to read `proc.text.as_str()` directly without cloning a `String`.

### 2.3 Step-by-Step Execution & Verification
1. **RED Pin:** Add unit tests in `ds/src/kstr.rs` covering:
   * Exact-fit (32-byte ASCII), overflow truncation (64-byte path), and multi-byte UTF-8 boundary truncation (`'#æ'` / 2-byte and 3-byte runes straddling index 31/32 without panicking).
   * Basename extraction (`/boot/boot` -> `boot`, `/amd64/bin/rhello` -> `rhello`, trailing slashes, empty fallback).
   * Residual byte scrubbing (`kstrcpy("long_process_name")` followed by `kstrcpy("rc")` leaves zero stale bytes in `buf[2..]`).
2. **Implement:** Land `KStr<32>`, wire `Proc::text`, `exec`, `rfork`, and `devproc` status output.
3. **2x GREEN:** Run `cargo xtask check`, `cargo xtask test`, and verify Harvey's `ps` (reading `/proc/*/status`) displays clean process names during the interactive boot gate (`cargo xtask boot-test`).

---

## Initiative 3: Host-Testable Pure-Logic Split for Rust Userland Crates

### 3.1 Upstream Context & Problem Statement
In `r9os/r9`, every Rust userland tool (`user/echo`, `user/sleep`, `user/factor`, `user/sh`) separates its pure parsing, tokenization, and state-machine logic into a library target (`lib.rs`) that compiles and runs `cargo test` natively on the developer's host OS (Linux/macOS), while `main.rs` remains a thin OS wrapper performing syscalls and descriptor I/O.

In `requaos/r9`, we already have real `std` support via `sys/src/libstd_r9` (`cargo xtask std` -> `x86_64-unknown-r9.json` + native static ELF64), and **Track P** will port Harvey's core userland utilities (`rc` helpers, text filters, `cmd/beacon`, `cmd/discover`, etc.) to idiomatic Rust. However:
* Booting QEMU + Harvey initrd to test edge cases in `rc` quoting, `DiscoveryBeaconV2` wire parsing, or Plan 9 command flag parsing (`ARGBEGIN`/`ARGEND` equivalents) takes seconds per iteration.
* Directly importing raw Plan 9 `/net` or `#c` paths inside algorithmic code couples business logic to the `r9` target, blocking native `cargo test` execution on the host.

Adopting upstream's **Pure-Core / Thin-Shell** crate convention adapted for **`std` Rust** (rather than upstream's `#![no_std]` `r9-libc` hack) gives Track P sub-50ms host unit testing *and* idiomatic `std` binaries on `r9`.

### 3.2 Target Design for `requaos/r9`

#### Dual-Target Crate Pattern (`std` Everywhere, Host + `x86_64-unknown-r9`)
Because `requaos/r9` utilities compile against `std` on both the host (`x86_64-unknown-linux-gnu` / `aarch64-apple-darwin`) and `r9` (`x86_64-unknown-r9`), we do **not** need an empty `r9-libc` shim crate. Instead, enforce a strict two-layer crate layout for all native Rust userland tools (starting with `rhello` / new Track P & Phase 4 `cmd/` utilities):

```text
user/<tool>/                 (or sys/src/cmd/<tool>/ per manifest convention)
├── Cargo.toml               # Standard binary + lib package; zero target-specific build scripts
└── src/
    ├── lib.rs               # PURE CORE: 100% host-testable std Rust (Read/Write traits, slices, parsers)
    │                        # Forbidden: raw syscalls, hardcoded "/net/..." opens, rfork
    ├── pal_r9.rs            # #[cfg(target_os = "r9")] Plan 9 /net, /env, #c, or raw syscall glue
    ├── pal_host.rs          # #[cfg(not(target_os = "r9"))] Mock/host adapter for integration tests
    └── main.rs              # THIN SHELL (< 50 LOC): parses env::args_os(), wires stdin/stdout/pal to lib::run()
```

#### Concrete Design Rules
1. **Stream Injection (`impl Read` / `impl Write`):** Command implementations expose `pub fn run<R: BufRead, W: Write, E: Write>(args: &[String], input: R, stdout: W, stderr: W) -> Result<ExitCode, ToolError>` in `src/lib.rs`. Host unit tests pass `&[u8]` cursors and `Vec<u8>` sinks in memory.
2. **Plan 9 Idiom Helpers (`r9-cmdlib` Shared Userland Crate):** Extract reusable, 100% host-testable Plan 9 userland idioms into a shared pure-Rust library crate (`user/cmdlib/`):
   * **Plan 9 Flag Parser (`ArgParser`):** Idiomatic safe Rust replacement for Plan 9 C's `ARGBEGIN` / `ARGEND` / `EARGF` macros (clustered short flags `-abc`, attached or next-arg values `-fval` / `-f val`, `--` stop).
   * **`rc`-Style Quoting & `tokenize`:** Single-quote lexical splitting (`'foo''bar'` -> `foo'bar`) and `%q` quoting used across Plan 9 control files (`/net/tcp/*/ctl`, `/srv`, `Waitmsg`, `factotum` key tuples).
3. **`xtask` Integration:**
   * Exclude `user/*` from bare-metal kernel target specs (matching upstream's workspace exclusion rule so kernel `--target aarch64-unknown-none` builds never touch `std` user crates).
   * Extend `cargo xtask test` with a `test-user` leg (or include `user/cmdlib` + `user/*` `--lib` targets directly in `cargo xtask test`) so every PR runs host unit tests on all userland library cores before building `x86_64-unknown-r9` native ELF64 images via `cargo xtask std`.

### 3.3 Pilot Targets in `requaos/r9`
1. **`user/cmdlib`:** Build and host-test `ArgParser` (`ARGBEGIN` semantics) and `tokenize` / `quote_rc` (`Waitmsg` & ctl-file tokenizer).
2. **Existing `rhello` / First Track P Utility (e.g., `echo` or `factor` / `cmd/beacon` parser):** Refactor into `src/lib.rs` + `src/main.rs`, register in `xtask/manifests/amd64/chain.toml`, verify `< 50 ms` host `cargo test` execution AND end-to-end execution as native static ELF64 inside QEMU via `cargo xtask std` + `boot-test`.

---

## 4. Phased Rollout & Gate Matrix

Execute the three initiatives as independent, atomic PRs in the following order:

| Order | PR / Milestone Scope | Crates Touched | Required Local Verification Gates |
| :--- | :--- | :--- | :--- |
| **PR 1** | **Inline `KStr<32>` & `Proc::text`** (Smallest blast radius; eliminates heap churn before console/SMP stress) | `ds/`, `port/` (`proc.rs`, `exec.rs`, `devproc.rs`) | `cargo xtask check` <br> `cargo xtask test` (`ds::kstr` boundary pins) <br> `cargo xtask boot-test` (`ps` output check) |
| **PR 2** | **Split `PRINTLOCK` / `IPRINTLOCK` Whole-Call Console** (Critical prerequisite for clean Phase 3 `-smp 2` bring-up) | `port/src/console.rs`, `x86_64/`, `aarch64/`, `riscv64/`, `UNSAFE-AUDIT.md` (if arch UART touched) | `cargo xtask check` <br> `cargo xtask test` (4-thread interleave + wedged `iprint` pins) <br> `cargo xtask boot-test` (`q35` & `virt` `-smp 2`) |
| **PR 3** | **Host-Testable `std` Userland Split (`user/cmdlib` + Pilot Tool)** (Sets template for Phase 4 `cmd/` & Track P ports) | `Cargo.toml`, `user/cmdlib/`, `xtask/` (`test` + `std` manifest) | `cargo test -p r9-cmdlib` (host) <br> `cargo xtask test` <br> `cargo xtask std` + `cargo xtask boot-test` |

---

## 5. Optional Local Git Inspection Commands

Before starting PR 1 and PR 2, you can inspect upstream's exact diffs locally without merging unrelated history into your working tree:

```sh
# Add upstream as a fetch-only remote (no tracking branches polluting main)
git remote add upstream-r9os https://github.com/r9os/r9.git 2>/dev/null || true
git fetch upstream-r9os main

# Inspect Initiative 1 (whole-call print lock & iprint discipline)
git log upstream-r9os/main --grep="Console\|print\|iprint" --oneline -n 10
git show 7e9ca40

# Inspect Initiative 2 (fixed Proc::text & kstrcpy commits)
git show 0e8f768
git show b9728df
```