# W1-A Baseline & Mechanical Lint Report

**Execution Timestamp:** 2026-12-14  
**Pipeline Role:** W1-A (Baseline & Mechanical Lint Runner)  
**Target Repository:** `/Users/neilskinner/code/r9`  
**Toolchain Environment:** `direnv exec /Users/neilskinner/code/r9` (Nix devshell, `rustc 1.95.0-nightly (842bd5be2 2026-01-29)`, QEMU 11.1.2)  

---

## Executive Summary

| Check # | Command / Step | Status | Warnings | Findings / Details |
|:---|:---|:---:|:---:|:---|
| 1 | `cargo xtask check` | **PASS** | 56 total warnings | Clean compile across `xtask`, `ds`, `port`, `aarch64`, `x86_64`, test targets |
| 2 | `cargo xtask clippy` | **PASS** | 127 warnings | `ds` (2), `crypto` (6), `port` (78), `x86_64` (37), `xtask` (4) |
| 3 | `cargo xtask clippy --arch aarch64 --config virtshell` | **PASS** | 148 warnings | `ds` (2), `crypto` (6), `port` (78), `aarch64` (58), `xtask` (4) |
| 4 | `cargo xtask clippy --arch x86-64 --config q35cpu` | **PASS** | 128 warnings | `ds` (2), `crypto` (6), `port` (78), `x86_64` (38), `xtask` (4) |
| 5 | `cargo xtask ureg-check && cargo xtask rfork-header --check` | **PASS** | 0 | 35 arm64 fields match, 26 amd64 fields match, negative control rejected; rfork.h in sync |
| 6 | `cargo run --manifest-path tools/retire-check/Cargo.toml -- --strict` | **PASS** | 0 | All 5 Phase 16 gates PASS (RETIRE-01 through RETIRE-05) |
| 7 | `python3 tools/r9-toolchain/scripts/audit_licenses.py` | **FAIL** | 188 findings | 499 third-party crates scanned; 0 copyleft; `THIRD_PARTY_LICENSES.md` is missing 93 crates |
| 8 | `cargo xtask test` | **PASS** | 0 test failures | ~1,400+ unit, integration, and pure userland core tests passed |
| 9 | Standalone `Cargo.toml` tests (`sys/src/lib/` & `tools/`) | **PASS / CONDITIONAL** | 1 platform issue | 14/15 crates 100% pass (388 tests); `r9-waybridge` daemon test fails on Darwin default temp dir (>104 byte socket path) |

---

## Detailed Check Results

### Step 1: `cargo xtask check`
- **Result:** **PASS** (Exit code: 0)
- **Duration:** 19s
- **Warning Count:**
  - `xtask`: 4 dead code warnings in `xtask/src/pcap.rs` (`frame_len`, `dst_mac`, `src_mac`)
  - `ds`: 1 dead code warning in `ds/src/slab.rs` (`SEQ_INC`)
  - `port`: 7 warnings:
    - `private_interfaces` in `port/src/netif.rs` (`INGRESS` static exposes private `IngressState`)
    - `dead_code` in `port/src/devip/netlog.rs` (`flags`)
    - `dead_code` in `port/src/devip/proto.rs` (`TCPSTAT_MAX_CONN`, `TCPSTAT_MAX_SEGMENT`)
    - `dead_code` in `port/src/mesh.rs` (`ChanGuard::disarm`, `MeshListener.announcer`)
    - `dead_code` in `port/src/netif.rs` (`Netif.link`)
  - `aarch64`: 2 warnings (unused imports in `aarch64/src/platform/raspi3b/uartpl011.rs`)
  - `x86_64`: 29 warnings (unused helper and selftest methods in `x86_64/src/fpu.rs`, `allocator.rs`, etc.)
  - `port` (test targets): 12 compiler warnings (unused imports, unused muts)
  - `crypto` (test targets): 1 unused import (`zeroize::Zeroizing`)

---

### Step 2: `cargo xtask clippy`
- **Result:** **PASS** (Exit code: 0)
- **Duration:** 11s
- **Warning Count:** 127 warnings
  - `ds`: 2 warnings (clippy::duplicated_attributes for `#![forbid(unsafe_code)]` in `slab.rs`, dead code `SEQ_INC`)
  - `crypto`: 6 warnings (clippy::needless_borrow in `noise_ik.rs`, clippy::new_without_default for `Blake3` and `Transcript`)
  - `port`: 78 warnings:
    - `clippy::too_many_arguments` (virtio GPU setup functions)
    - `clippy::len_without_is_empty` (`GpuDma` trait)
    - `clippy::type_complexity` (`allocator.rs`)
    - `clippy::should_implement_trait` (`ChanTransport::next`)
    - `clippy::collapsible_if`, `clippy::single_match`, `clippy::manual_div_ceil`
  - `x86_64`: 37 warnings:
    - `clippy::type_complexity` (`allocator.rs`)
    - `clippy::question_mark` (`rtc.rs`, `fault.rs`)
    - `clippy::collapsible_if` (`exec.rs`)
    - `clippy::useless_format` (`fault.rs`)
    - `clippy::manual_div_ceil` (`syscall.rs`)
    - `clippy::needless_borrow` (`main.rs`)

---

### Step 3: `cargo xtask clippy --arch aarch64 --config virtshell`
- **Result:** **PASS** (Exit code: 0)
- **Duration:** 13s
- **Warning Count:** 148 warnings
  - `ds`: 2 warnings
  - `crypto`: 6 warnings
  - `port`: 78 warnings
  - `aarch64`: 58 warnings:
    - `clippy::useless_format` (`fault.rs:827`)
    - `clippy::collapsible_if` (`proc.rs:2071`, `proc.rs:4469`)
    - `clippy::assign_op_pattern` (`proc.rs:3265`)
    - `clippy::too_many_arguments` (`syscall.rs:504`, `vm.rs:673`)
    - `clippy::double_ended_iterator_last` (`syscall.rs:1654`)
    - `clippy::needless_return` (`vm.rs:508`)

---

### Step 4: `cargo xtask clippy --arch x86-64 --config q35cpu`
- **Result:** **PASS** (Exit code: 0)
- **Duration:** 13s
- **Warning Count:** 128 warnings
  - `ds`: 2 warnings
  - `crypto`: 6 warnings
  - `port`: 78 warnings
  - `x86_64`: 38 warnings (includes `clippy::single_match` in `pci.rs:2023`, `clippy::manual_div_ceil`, `clippy::question_mark`, `clippy::collapsible_if`)

---

### Step 5: `cargo xtask ureg-check && cargo xtask rfork-header --check`
- **Result:** **PASS** (Exit code: 0)
- **Details:**
  - `ureg-check`:
    - Verified 35 fields match `sys/bootstrap/arm64/include/ureg.h`
    - Verified 26 fields match `sys/bootstrap/amd64/include/ureg.h`
    - Negative control fired as expected (mutated copy `cs -> cseg` was rejected with a named-field diff)
  - `rfork-header --check`:
    - `sys/include/rfork.h` verified byte-for-byte against constants in `port/src/rfork.rs`.

---

### Step 6: `retire-check --strict`
- **Result:** **PASS** (Exit code: 0)
- **Gate Breakdown (5/5 PASS):**
  - **RETIRE-01 (PASS):** Every device in devtab is safe Rust.
    - 18 clean devices registered, 0 open, 18 `#![forbid(unsafe_code)]` declared, 0 unsafe sites.
  - **RETIRE-02 (PASS):** No Harvey C binary beyond named bootstrap set.
    - 911 staged binary entries: 899 `R9_NATIVE`, 12 `CARRIED_BOOTSTRAP`, 0 `HARVEY_REMAINING`.
  - **RETIRE-03 (PASS):** Self-hosting supply works with Harvey tree absent.
    - `vendor/apex` 14/14 intact, `r9-toolchain` 6/6 present, bootstrap 6/6 staged, `vendor/harvey` absent.
  - **RETIRE-04 (PASS):** Every composed gate runs without Harvey.
    - 0 Harvey references in 61 scanned files; 40 of 40 gate scripts are Harvey-free.
  - **RETIRE-05 (PASS):** `vendor/harvey` removed and README carries Phase 16 banner.
    - Banner verified at README line 11; archive record present.

---

### Step 7: `audit_licenses.py`
- **Result:** **FAIL** (Exit code: 1, 188 findings)
- **Metrics:**
  - Scanned: 91 `Cargo.lock` files, 113 `Cargo.toml` files.
  - Resolved: 499 third-party crates (name/version/checksum).
  - Licence breakdown: 0BSD (2), Apache-2.0 (19), Apache-2.0 WITH LLVM-exception (1), BSD-3-Clause (8), CC0-1.0 (1), ISC (4), MIT (463), Unicode-3.0 (2), Zlib (3), bzip2-1.0.6 (1).
  - Copyleft / restrictive licences elected: **0** (Clean).
  - Optional copyleft alternatives rejected: `r-efi@5.3.0` (elected MIT), `r-efi@7.2.0` (elected MIT).
  - NOTICE files identified: 1 (`cfg_aliases@0.2.2`).
- **Failure Cause:**
  - Inventory coverage in `THIRD_PARTY_LICENSES.md` is **406 / 499**.
  - Exactly 93 third-party crates are missing from `THIRD_PARTY_LICENSES.md`, generating 188 findings (each missing an inventory row/heading and checksum record).
  - *Remediation Note:* The script supports `--write` to regenerate `THIRD_PARTY_LICENSES.md`, but modifying tracked files was prevented in compliance with the read-only audit rule.

---

### Step 8: `cargo xtask test`
- **Result:** **PASS** (Exit code: 0)
- **Duration:** 4m 00s
- **Coverage Summary:**
  - `port` unittests: 501 passed, 0 failed, 1 ignored
  - `port` integration test suites: 37 suites, 0 failed (including AEAD wire/transport/fid/lease, devip parity, devdraw, devgpu, devvm, paqfs, fossil, venti)
  - `crypto`: 15 unit tests + 8 integration suites (BLAKE3, RFC vectors, cert chains, session) + doctests
  - `ds`: 121 unit tests passed, 0 failed, 3 ignored
  - `fossil`: 4 suites (`dir_large`: 25.77s, `fs`: 9 tests, `gc`: 16 tests, `tree`: 9 tests)
  - `venti`: 7 suites (`consolidate`: 7 tests, `gc`: 12 tests, `index`: 14 tests, `plan`: 7 tests, `scale`: 1 test, `store`: 14 tests, `tag_codec`: 9 tests)
  - `aarch64`: 141 unittests passed, 0 failed
  - `xtask`: image manifest & stage tests, `lintcontract` tests
  - `test-9p`: 9P2000.aead wire pins
  - `test-user`: Rust userland pure cores (`mount`: 18 tests, `factotum`: 24 tests, `domctl`: 22 tests, `cpusrv`: 19 tests, `r9term-vfs`: 12 tests, `r9term-android-ffi`: 19 tests, `r9term-proto`: 19 tests, `r9term-draw`: 14 tests)
  - **Total failures:** 0

---

### Step 9: Standalone Host Tests (`sys/src/lib/` and `tools/`)
All standalone manifests supporting host `cargo test` were tested:

| Crate / Manifest | Tests Passed | Tests Failed | Notes |
|:---|:---:|:---:|:---|
| `sys/src/lib/r9-rbac` | 4 | 0 | Policy trie, demotion, guardrails |
| `sys/src/lib/r9-roads` | 4 | 0 | CRL verification, leaf auth |
| `sys/src/lib/notify-r9` | 11 | 0 | QID vers diff, debouncer, watcher |
| `sys/src/lib/r9-draw` | 39 | 0 | Color, geom, frame, display_wire, interop |
| `sys/src/lib/r9-gpui` | 20 | 0 | Input, platform, scene, sync |
| `sys/src/lib/r9-nixcfg` | 117 | 0 | Parser, merge, schema, evaluator parity |
| `sys/src/lib/r9-venus` | 12 | 0 | Wire builder, shadow log, fence |
| `tools/mig-verify` | 11 | 0 | M8 cluster, GPU infer, proc/vm live swap |
| `tools/nixcfg-parity` | 4 | 0 | Nix vs Rust bit-exact evaluation |
| `tools/perm-suites` | 14 | 0 | Suites 1, 2, 3, 5 (leases, federation, upas) |
| `tools/r9-mkpaqfs` | 23 | 0 | Interop, reproducible builds, kerndate |
| `tools/r9-toolchain/crates/r9-elfcheck` | 28 | 0 | ELF64 conformance, APEX/APE symbols |
| `tools/retire-check` | 19 | 0 | Fixture suites & live tree tests |
| `tools/r9term` (5 workspace crates) | 92 | 0 | android-ffi (19), desktop (28), draw (14), proto (19), vfs (12) |
| `tools/r9-waybridge` (default TMPDIR) | 44 | **1** | `daemon_accepts_a_wayland_socket_and_serves_registry_globals` FAILED |
| `tools/r9-waybridge` (`TMPDIR=/tmp`) | 45 | 0 | Passes 100% when socket path fits Darwin's 104-byte limit |

#### Special Finding on `tools/r9-waybridge`:
- **Failure:** `daemon_accepts_a_wayland_socket_and_serves_registry_globals` panics waiting for `wayland-0` socket creation.
- **Root Cause:** In `tools/r9-waybridge/tests/daemon.rs`:
  ```rust
  let root = temp_root();
  let socket = root.join("wayland-0");
  ```
  On macOS (Darwin), `std::env::temp_dir()` resolves to `/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/`. With the test's naming convention (`r9-waybridge-daemon-<pid>-<nanos>/wayland-0`), the full path is 108 bytes. On Darwin, `sockaddr_un.sun_path` has a hard limit of 104 bytes (`sizeof(sun_path) == 104`), so `UnixListener::bind()` fails with `EINVAL`.
- **Verification:** Setting `TMPDIR=/tmp` reduces path length to ~45 bytes, and all 45 tests in `tools/r9-waybridge` pass immediately.

---

## Actionable Takeaways for Stabilization

1. **Third-Party License Manifest Out of Sync:**
   - 93 newly integrated third-party crates need to be added to `THIRD_PARTY_LICENSES.md`.
   - Running `python3 tools/r9-toolchain/scripts/audit_licenses.py --write` will resolve the 188 license audit findings.

2. **Darwin Unix Domain Socket Path Limit in `r9-waybridge` Test:**
   - In `tools/r9-waybridge/tests/daemon.rs`, `temp_root()` should either use `/tmp` directly on Darwin or use a shorter prefix (e.g. `r9wb-<pid>-<nanos>`) so the combined path does not exceed 104 bytes on macOS.

3. **Compiler & Clippy Warning Burn-down:**
   - Dead code warnings in `xtask/src/pcap.rs` (`frame_len`, MAC fields).
   - Visibility mismatch in `port/src/netif.rs` (`pub(crate) static INGRESS: IrqSpinLock<IngressState>`).
   - Dead code in `ds/src/slab.rs` (`const SEQ_INC`).
   - 78 Clippy warnings in `port` and 58 in `aarch64` / 38 in `x86_64` (mostly missing `div_ceil`, `collapsible_if`, `too_many_arguments`, and `needless_borrow`).
