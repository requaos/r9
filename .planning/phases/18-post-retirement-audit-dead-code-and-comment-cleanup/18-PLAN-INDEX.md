# Phase 18 Plan Index — Post-Retirement Codebase Audit, Dead-Code Pruning & Comment Cleanup

> **Phase:** `18-post-retirement-audit-dead-code-and-comment-cleanup` (Milestone v4.0, post-Phase 16 Harvey Retirement).
> Imported from Antigravity session `1286316f-b45c-4d42-bab3-85626dfacac9` on 2026-12-14.
> See [`18-STATE.md`](./18-STATE.md) for the exact resume checkpoint, merged vs. unmerged worktree commits, and next steps.

| Plan ID | Wave | Description | Status |
| :--- | :--- | :--- | :--- |
| `18-01` | Wave 1 | Baseline mechanical checks (`clippy`, `miri`, `retire-check`, `audit_licenses`), live smoke & static scout (`W1-A..C`) | Complete |
| `18-02a` | Wave 2A | Bug & correctness audit — Kernel core (`W2-T1A..C`, `W2-T2A..C`, 45 commits) | Complete & merged (`4dc59c5f`..`e2940a80`) |
| `18-02b` | Wave 2B | Bug & correctness audit — Daemons, storage, shell, CLI, GUI & host tools (`W2-T3A..B`, `W2-T4A..C`, 41 + 4 integration commits) | Complete & merged (Coordinator Gate PASS) |
| `18-03` | Wave 3 | Prune dead code & retired scaffolding (`W3-A..D`, 12 commits across 4 merges `9e11bb63`..`4b82766c`) | Complete & merged |
| `18-04` | Wave 4 | Strictly comment-only audit (`W4-A..F`, 6 merges `568b3e24`..`de29ffc2` + 2 doc fixes `cc016297`, `34ec05da`) | Complete & merged |
| `18-05` | Wave 5 | Truth-source doc & knowledge-graph sync (`UNSAFE-AUDIT.md`, `HowItWorks.md`, `README.md`, `WINDOWS.md`, `graphify-out/` at `79513238`) (`W5-A..B`) | Complete & merged |

## 1. Scope & Review Against Baseline (`ad074146`)

### Key Findings & Adjustments
1. **Stage 1 Feature/Retirement Work Already Merged on `main`:**
   - `06-13` live discovery close-out (`80159e1f`)
   - `06-14` BulkPage `aead_pager`, remote exec, and `migd` sealed page staging (`a0cf9aaf`, `adbc593f`, `4f98b7b1`)
   - Phase 12 Wave 3 manifest swaps / `RETIRE-02` (`5ec783d0`)
   - Phase 16 `RETIRE-04` Harvey cutover (`5b2de77e`..`17ecedd1`), followed by native `rio` desktop commits (`bd7d0f54`..`ad074146`)
   - Wave 1 therefore ran centralized mechanical checks (`clippy`, `miri`, `ureg-check`, `rfork-header`, `retire-check --strict`, `audit_licenses.py`, live `boot-r9-smoke`) plus static `file:line` hitlist scouts.

2. **Expanded Crate & Subsystem Coverage:**
   - **Arch kernel files (Tier 1):** `{aarch64,x86_64}/src/{aead_fault,exec,kmem,directmap,maplog,notes,pagealloc,proc_mig,sharedseg,swtch,vmm,cache,fpu}.rs` and `.S` trap/switch assembly.
   - **`port/` unsafe floor & VM/IPC/security core (Tiers 1–2):**
     - Tier 1: `port/src/{framestore,globalalloc,mcslock}.rs`, `devip_waker`, and paging/swap/reclaim (`pagecache`, `pageout`, `pager_bridge`, `swap*`, `superpage`, `reclaim_batch`).
     - Tier 2: `port/src/{aead_loop,devcap,devssl,exportfs,proc_mig,migration_wire,elf,chan,fdgrp,rfork,sched}.rs`.
   - **Top-level storage, standalone libs & tools (Tiers 3–4 & Waves 3–4):**
     - `fossil/`, `venti/`, `sys/src/lib/{r9-rbac,r9-roads,r9-venus,r9-draw,r9-gpui,r9-nixcfg,notify-r9}`, `rio`/`acme`/`sam`, `sys/src/cmd/r9-rebuild`, `tools/{r9-mkpaqfs,r9term,r9-toolchain,r9-waybridge,mig-verify,perm-suites,nixcfg-parity,retire-check}`, root `Cargo.toml`, and `nix/`.
   - **`riscv64/` explicit exclusion:** Per root `Cargo.toml:13-14`, `riscv64` is never compiled by gates and stays excluded.

3. **Parallelization & Merge Rules:**
   - Strictly file-disjoint slices in isolated worktrees. No cross-crate public signature changes during parallel waves.
   - Merge in blast-radius order: **Tier 1 → Tier 2 → Tier 3 → Tier 4**.
   - Subagents run scoped package tests (`cargo test -p <crate>`) per atomic `RED → GREEN` commit; coordinator runs full `cargo xtask clippy && cargo xtask test` and live QEMU gates once per wave merge.

---

## 2. Execution Topology

```mermaid
flowchart TD
    subgraph W1["Wave 1 — Baseline, Mechanical Gates & Scout (COMPLETE)"]
        W1A["W1-A: Host Clippy/Test/Lint/License/Retire"]
        W1B["W1-B: Miri + Live aarch64 Smoke Gate"]
        W1C["W1-C: Static Hitlist Scout"]
    end

    subgraph W2A["Wave 2A — Bug Audit: Kernel Core (COMPLETE & MERGED)"]
        T1A["W2-T1A: aarch64 MMU/Trap/SMP/Proc"]
        T1B["W2-T1B: x86_64 MMU/Trap/SMP/Proc"]
        T1C["W2-T1C: ds + crypto + port Unsafe Floor & Paging/Swap"]
        T2A["W2-T2A: port VFS, Chan, Security & Lifecycle"]
        T2B["W2-T2B: port devip, Mesh, devmnt & AEAD Loop"]
        T2C["W2-T2C: port Hardware & Virtual Devices"]
    end

    subgraph W2B["Wave 2B — Bug Audit: Daemons, Libs & Userland (COMPLETE & MERGED)"]
        T3A["W2-T3A: Auth/Crypto/RBAC/Migration Daemons & Libs"]
        T3B["W2-T3B: fossil + venti + roadssrv + upas + r9-venus"]
        T4A["W2-T4A: rc, Boot Chain, ramfs, paqfs & libstd_r9"]
        T4B["W2-T4B: Multi-Call CLI Waves U1–U6"]
        T4C["W2-T4C: Desktop/GUI (rio, r9-draw) & Host Tools"]
    end

    subgraph W3["Wave 3 — Prune Dead Code & Retired Scaffolding (COMPLETE & MERGED)"]
        W3A["W3-A: aarch64 + x86_64"]
        W3B["W3-B: port + ds + crypto"]
        W3C["W3-C: fossil + venti + sys/*"]
        W3D["W3-D: xtask + tools/* + nix + Cargo.toml"]
    end

    subgraph W4["Wave 4 — Strictly Comment-Only Audit (COMPLETE & MERGED)"]
        W4A["W4-A: aarch64 + x86_64 (SAFETY & HW quirks)"]
        W4B["W4-B: port VFS/VM/Core + ds/tpht"]
        W4C["W4-C: port devip/mesh + Devices"]
        W4D["W4-D: crypto + fossil + venti + sys/src/lib/*"]
        W4E["W4-E: sys/src/libstd_r9/examples/*"]
        W4F["W4-F: xtask + tools/* + Cargo.toml"]
    end

    subgraph W5["Wave 5 — Truth-Source Doc & Graph Sync (COMPLETE & MERGED)"]
        W5A["W5-A: UNSAFE-AUDIT.md + HowItWorks.md"]
        W5B["W5-B: README.md + .planning/WINDOWS.md + graphify update"]
    end

    W1 --> W2A --> W2B --> W3 --> W4 --> W5
```

---

## 3. Detailed Task Breakdown

### Wave 1 — Baseline, Mechanical Checks & Static Scout
- **W1-A:** `cargo xtask check`, `cargo xtask clippy` (default, aarch64 `virtshell`, x86-64 `q35cpu`), `cargo xtask ureg-check`, `cargo xtask rfork-header --check`, `tools/retire-check --strict`, `tools/r9-toolchain/scripts/audit_licenses.py`, `cargo xtask test`, standalone `sys/src/lib/*` & `tools/*` tests.
- **W1-B:** `cargo xtask miri --seeds 16` + live `nix run .#boot-r9-smoke`.
- **W1-C:** Static `file:line` hitlists for `unsafe`, `.unwrap()`/`.expect()`/unchecked indexing, `#[allow(dead_code)]`/retired shims, and diary comments.

### Wave 2 — Bug & Correctness Audit (Atomic `RED → GREEN` Commits)
Rules:
- Each bug fix is its own atomic `RED → GREEN` commit with a regression test.
- No cross-crate public API changes without coordinator approval.
- No broad comment cleanup; log glaringly false comments in `scratch/false_comments_<id>.md` for Wave 4.

#### Wave 2A — Kernel Core (Tier 1 & Tier 2)
| ID | Exact File Ownership | Audit Focus |
| :--- | :--- | :--- |
| **W2-T1A** | `aarch64/src/` (`trap*`, `vm`, `fault`, `aead_fault`, `usermem`, `swap_arch`, `proc`, `proc_mig`, `syscall`, `smp`, `swtch*`, `maplog`, `notes`, `sharedseg`, `vmm`, `cache`, `kmem`, `exec`, `fpu`, `pagealloc`) | `unsafe` soundness, ARM64 TLB/icache/`CTR_EL0`/barriers, IRQ lock rules, `LockRank`, `Ureg`/ABI widths, VA overflow. |
| **W2-T1B** | `x86_64/src/` (`trap`, `fault`, `aead_fault`, `usermem`, `swap_arch`, `proc`, `proc_mig`, `syscall`, `smp`, `swtch`, `directmap`, `maplog`, `notes`, `sharedseg`, `vmm`, `cache`, `seg`, `exec`, `fpu`, `pagealloc`, `ap_trampoline.S`) | `unsafe` soundness, IPI TLB shootdowns, q35 LAPIC/directmap, `LockRank`/IRQ-off, syscall ABI widths, canonical addresses. |
| **W2-T1C** | `ds/`, `crypto/`, `port/src/{framestore,globalalloc,mcslock,pagealloc,palloc,bitmapalloc,allocator*,pagecache,pageout,pager_bridge,swap*,superpage,reclaim_batch,smp,rendez}.rs` | TPHT concurrency & Miri soundness, unsafe floor invariants, evictor/rmap races, crypto nonce/tag/constant-time/zeroize. |
| **W2-T2A** | `port/src/{namec*,chan*,fid,fdgrp,pgrp,union,attach,devroot,devdup,devenv,devpipe,devsrv,devcons,console*,devproc,devcap*,devssl*,exportfs,elf,kproc,rfork,sched,proc_mig,migration_wire,errstr,paqfs}.rs` | Untrusted-input panics, `Chan`/fd refcount leaks on rollback, `ORCLOSE`, `devcap`/`devssl`, lock ordering. |
| **W2-T2B** | `port/src/{devip*,devether*,netif,devmnt,mesh,mesh_route,aead_loop,legacy_9p,lease,ring,rx_chain_tests}.rs` | Wire bounds panics, `devmnt` tag/fid rollback, BulkPage/AEAD replay & short frames, socket/conv leaks. |
| **W2-T2C** | `port/src/{devsd*,devgpu,devdraw,devaudio,devvm,devvirtioport,virtio*,image,fdt,tod}.rs` | VirtIO descriptor bounds, draw/GPU rect & audio ring integer overflow, DMA/queue rollback. |

#### Wave 2B — Daemons, Storage, Libs & Userland (Tier 3 & Tier 4)
| ID | Exact File Ownership | Audit Focus |
| :--- | :--- | :--- |
| **W2-T3A** | `sys/src/lib/{r9-rbac,r9-roads}`, `sys/src/libstd_r9/examples/{factotum,domctl,enrollsrv,cpusrv,migd,migctl,beacon,discover}` | Fail-closed RBAC/capability verification, secret zeroization on drop/error, replay/nonce/CRL/ticket expiry, wire bounds. |
| **W2-T3B** | `fossil/`, `venti/`, `sys/src/lib/r9-venus`, `sys/src/libstd_r9/examples/{fossilsrv,ventisrv,roadssrv,upas,upas-tools}` | Corrupt block/score/snapshot bounds, `fossil/src/rbac.rs` enforcement, Venti arena/index overflows, mail/roads path traversal. |
| **W2-T4A** | `sys/src/libstd_r9/{overlay,ld,tests}`, `examples/{rc,boot,init,substrateinit,smokeinit,markerinit,ramfs,paqfs,mount,bind,srvtest,r9-9p,cmdlib}` | `rc` parser/quoting/pipeline parity, early boot mount/init error propagation, `ramfs`/`paqfs` malformed path/stat handling. |
| **W2-T4B** | `examples/{coreutils,archivetools,devtools,doctools,fstools,auxtools,nettools,cat,echo,ls,wc,r9-cc,r9-rebuild,inst}`, `sys/src/cmd/r9-rebuild`, `sys/src/lib/r9-nixcfg` | Plan 9 flag parsing, broken-pipe/non-UTF8/empty-file/permission exit-status parity, archive path sanitization. |
| **W2-T4C** | `sys/src/lib/{r9-draw,r9-gpui,notify-r9}`, `examples/{rio,acme,sam,fbcons,guitools,audiomux,games,chat-rs,r9-infer,r9sl}`, `tools/{r9-mkpaqfs,r9term,r9-toolchain,r9-waybridge,mig-verify,perm-suites,nixcfg-parity}` | Window/rect bounds & `/dev/winname` in `rio`/`r9-draw`, `r9-mkpaqfs` bounds, `r9term` reconnect/EOF, host CLI error exits. |

### Wave 3 — Prune Dead Code & Retired Scaffolding
| ID | Exact File Ownership | Verification Inside Worktree |
| :--- | :--- | :--- |
| **W3-A** | `aarch64/` + `x86_64/` | `cargo xtask check` + arch clippy legs |
| **W3-B** | `port/` + `ds/` + `crypto/` | `cargo clippy -p port -p ds -p crypto --all-targets && cargo test -p port -p ds -p crypto` |
| **W3-C** | `fossil/` + `venti/` + `sys/` | `cargo test -p fossil -p venti` + userland build check |
| **W3-D** | `xtask/` + `tools/*` + `nix/` + root `Cargo.toml` | `cargo test -p xtask` + `retire-check --strict` |

*Coordinator Gate after Wave 3:* `cargo xtask check && cargo xtask clippy && cargo xtask test`.

### Wave 4 — Comment Audit (Strictly Comment-Only Commits)
Hard Guardrail: `git diff` MUST confirm **only comment lines (`//`, `///`, `//!`, `/* */`, `#`) changed** — zero code/AST token edits — plus `cargo xtask clippy` (`undocumented_unsafe_blocks = "deny"`). Stage any multi-paragraph architecture notes worth keeping into `scratch/arch_notes_<id>.md` for Wave 5.

| ID | Exact File Ownership | Focus |
| :--- | :--- | :--- |
| **W4-A** | `aarch64/src/` + `x86_64/src/` | Verify/tighten `// SAFETY:`, `LockRank`, IRQ, q35 LAPIC & `CTR_EL0` comments; strip stale diary/retired claims. |
| **W4-B** | `port/src/` (VFS, VM/paging, allocator, `framestore`, `mcslock`, `proc_mig`, `devcap`, `devssl`) + `ds/` | Verify `port` & `ds/tpht` `// SAFETY:` floor, lock ranks, `ORCLOSE`/`stat(5)` wire invariants. |
| **W4-C** | `port/src/` (`devip*`, `devether*`, `devmnt`, `mesh*`, `aead_loop`, `#G/#i/#A/#V/#S/#P`) | Keep wire-shape & VirtIO/DMA ordering notes; strip Phase 6/8/13/14 diary prose. |
| **W4-D** | `crypto/` + `fossil/` + `venti/` + `sys/src/lib/*` | Prune plan IDs, dates, and paraphrasing comments across safe crates. |
| **W4-E** | `sys/src/libstd_r9/{examples,overlay,tests}` + `sys/src/cmd/*` | Mechanical diary/paraphrase cleanup across 70+ binaries. |
| **W4-F** | `xtask/src/` + `tools/*` + `nix/` + root `Cargo.toml` | Condense plan-number history in `Cargo.toml` & `xtask`; keep `check-cfg` rule notes concise. |

### Wave 5 — Final Truth-Source Doc & Knowledge-Graph Sync
| ID | Exact File Ownership | Scope |
| :--- | :--- | :--- |
| **W5-A** | `UNSAFE-AUDIT.md`, `HowItWorks.md`, `docs/` (if needed) | Reconcile every remaining `unsafe` block count/location in `UNSAFE-AUDIT.md`; fold Wave 4 `scratch/arch_notes_*.md` into `HowItWorks.md`. |
| **W5-B** | `README.md`, `.planning/WINDOWS.md`, `graphify-out/` | Sync `README.md` & `.planning/WINDOWS.md`; run `graphify update .` so `graphify-out/` matches the final tree. |
