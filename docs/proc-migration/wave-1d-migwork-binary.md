# Wave 1 (`P1D`): `migwork` Guest Verification Binary

* **Worktree / Branch:** `../wt-mig-work` / `mig-migwork` (branched from merged Wave 0)
* **Exclusive Scope:** `sys/src/libstd_r9/examples/migwork/**` (brand-new standalone crate)
* **Parallelism:** Runs 100% in parallel with `P1A`, `P1B`, `P1C`, `P2C`.

## Hard Rules
- Create ONLY files under `sys/src/libstd_r9/examples/migwork/`. Do NOT edit any other crate.
- `#![forbid(unsafe_code)]`. Zero `unsafe`. Zero external crates beyond `std` (follow `examples/rhello/Cargo.toml`).
- Keep CLI invocations short (`< 96` bytes total) to respect `r9`'s 128-byte exec arg limit.
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~15k Tokens)
1. `sys/src/libstd_r9/examples/rhello/Cargo.toml`
2. `sys/src/libstd_r9/examples/rhello/src/main.rs`

---

## Locked CLI & Output Contract (Consumed by P2C & Wave 3)

### 1. `migwork compute [--ticks <N>] [--delay-ms <MS>] [--out <PATH>]`
- Defaults: `ticks = 40`, `delay_ms = 150`, `out = stdout` (if `--out` is passed, append-flush every line to `<PATH>` AND stdout).
- Allocates a 256 KiB heap `Vec<u64>` (`32,768` entries), seeds deterministically, maintains a stack-allocated `[u64; 64]` rolling state and an `f64` FPU accumulator (`acc = acc * 1.0001 + (tick as f64) * 0.25`).
- On each tick `1..=N`:
  - Mutates heap + stack + FPU deterministically and computes a 64-bit FNV-1a hash over heap + stack + `acc.to_bits()`.
  - Prints `TICK <tick> HASH <hex16>\n` and flushes.
  - Sleeps `Duration::from_millis(delay_ms)`.
- After tick `N`: verifies the final hash against an independently recomputed closed-form reference run for `N` and checks `acc.is_finite()`. Prints `MIGWORK-COMPUTE-PASS final_hash=<hex16>\n` and exits `0` (or `MIGWORK-COMPUTE-FAIL` and non-zero on mismatch).

### 2. `migwork threads [--ticks <N>] [--delay-ms <MS>]`
- Defaults: `ticks = 30`, `delay_ms = 150`.
- Declares `thread_local! { static TLS_ID: Cell<u64> = const { Cell::new(0) }; }`.
- Sets main thread `TLS_ID = 100`. Spawns 2 workers (`std::thread::spawn`, exercising `RFMEM | RFSTACK` + per-thread `Tos` pages), setting `TLS_ID = 201` and `TLS_ID = 202`.
- Shares `Arc<(AtomicU64, Mutex<Vec<(u64, u64)>>)>` across all 3 threads.
- Each tick, every thread:
  - Asserts `TLS_ID.get()` still equals its assigned ID (`100` / `201` / `202`).
  - Asserts `Instant::now()` is monotonic (`now >= prev`).
  - Increments the shared atomic counter and pushes `(tls_id, tick)` under the mutex.
  - Sleeps `delay_ms`.
- Main thread prints `THREADS-TICK <tick> sum=<val>\n` each tick, joins both workers, asserts total increments == `3 * N` and every `(tls_id, tick)` present, prints `MIGWORK-THREADS-PASS\n`, exits `0`.

### 3. `migwork nsfd [--ticks <N>] [--delay-ms <MS>] [--work-dir <DIR>]`
- Defaults: `ticks = 30`, `delay_ms = 150`, `work_dir = /tmp/migwork-ns`.
- Setup before tick loop:
  - Sets env `MIG_TEST=hello_r9`.
  - Creates `work_dir/sub`, writes a 128-byte deterministic fixture `work_dir/sub/seek.dat`, opens it, reads bytes `0..32` (leaving FD offset at `32`), and `std::env::set_current_dir("work_dir/sub")`.
  - Creates an intra-process pipe (opening `#|/data` and `#|/data1` on `target_os = "r9"` via `std::fs::OpenOptions` / `std::os::r9`, with `std::io::pipe` fallback on host tests) and writes `b"PIPE-PRE-MIG-PAYLOAD-0123456789"` into the write end WITHOUT reading it yet.
  - Prints `NSFD-READY pid=<pid>\n` and flushes.
- Loops `1..=N` sleeping `delay_ms` and printing `NSFD-TICK <tick>\n`.
- After loop:
  - Asserts `std::env::var("MIG_TEST").as_deref() == Ok("hello_r9")`.
  - Asserts `std::env::current_dir()` ends with `sub`.
  - Reads 32 bytes from the open `seek.dat` FD and asserts they match bytes `32..64` of the fixture.
  - Reads the unread buffered bytes from the pipe read end and asserts `b"PIPE-PRE-MIG-PAYLOAD-0123456789"`, then writes `b"PIPE-POST-MIG"` to the write end and reads `b"PIPE-POST-MIG"` back.
  - Prints `MIGWORK-NSFD-PASS\n` and exits `0`.

---

## Verification
Add host unit tests inside `migwork/src/main.rs` (`#[cfg(test)]`) verifying all 3 modes finish cleanly (`ticks = 3, delay_ms = 5`), then run TWICE consecutively:
```sh
cargo test --manifest-path sys/src/libstd_r9/examples/migwork/Cargo.toml
cargo xtask std --arch aarch64 --program migwork
cargo xtask std --arch x86-64 --program migwork
```
Commit cleanly on `mig-migwork`.
