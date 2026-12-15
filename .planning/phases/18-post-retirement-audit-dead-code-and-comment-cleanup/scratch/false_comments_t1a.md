# Wave 2 Tier 1A (`aarch64/src/`) — Glaringly False / Stale Comments for Wave 4

Recorded during W2-T1A soundness audit (left untouched in Stage 2 per atomic bug-fix discipline):

1. **`aarch64/src/proc.rs` (`Proc::set_errstr`, ~line 1934)**:
   - Comment claims: `"libc's %r reads errstr, though no measured binary does so this era"`
   - Reality: Both Plan 9 C userland and `libstd_r9` (`errstr` / `rerrstr`) actively read and swap `errstr`.

2. **`aarch64/src/proc.rs` (`Proc::validate_user_range`, ~lines 1957–1966)**:
   - Comment claims: `"r9's user entries are currently AllRW for both text and data"` and `"Caveat (single-process era)... nested demand-paging from syscall context is out of scope this era"`.
   - Reality: `Text`, `Rodata`, `AttachedReadOnly`, and untouched `Data` map `AllRo` (`ro_user_text` / `ro_user_data`); SMP is live; and `usermem` (`UserSlice` / `UserSliceMut` / `UserString`) explicitly demand-pages and pins user pages from syscall context via `fault::ensure_user_resident`.

3. **`aarch64/src/proc.rs` (`Proc` struct doc, ~lines 1353 & 1406)**:
   - Comment claims: `"root_table: ... pagealloc'd, never freed in the single-process era"` and `"Top of this proc's 16 KiB kernel stack"`.
   - Reality: `root_table` and `kstack` are freed via `moribund_reap` / `free_construction_pages`, and the kernel stack is `KSTACK_PAGES = 12` (48 KiB total: 1 guard page + 11 mapped pages = 44 KiB).

4. **`aarch64/src/proc.rs` (`free_construction_pages` ~line 2298 & `rfork` ~line 5237)**:
   - Comment claims: `"its seven leaves are cleared"` and `"the child's kstack is freshly mapped (4 pages, construction)"`.
   - Reality: `KSTACK_MAPPED_PAGES` is 11 leaves (`KSTACK_PAGES = 12`).

5. **`aarch64/src/proc.rs` (`kproc_sleep_ms`, ~line 2843)**:
   - Comment claims: `"timer.rs's TICKS_PER_SEC — 100 Hz = 10 ms this era"`.
   - Reality: `virt/timer.rs` runs at `TICKS_PER_SEC = 1000` (1 kHz = 1 ms per tick, as other comments in `proc.rs` state).

6. **`aarch64/src/proc.rs` (~lines 4955–4964) & `aarch64/src/syscall.rs` (~lines 1995–1999)**:
   - Comment claims: `"Text and Tos keep this era's eager copy"` and `"pages brk_-grown or demand-faulted by one sharer AFTER the fork are per-proc"`.
   - Reality: `Text` and `Rodata` share frames through `PageCache` (`rfork_share_image_page`), and `rfmem_brk_set` maps `brk_`-grown pages across all `RFMEM` family members.

7. **`aarch64/src/exec.rs` (~lines 7–8, 568–575, 684)**:
   - Comment claims: `"Text/stack/tos fault in on demand"` and `"nested demand-paging from syscall context is forbidden... the Tos stay demand-paged"`.
   - Reality: `seed_user_pages` eagerly allocates and maps both the `Tos` page and the initial top-of-stack seed page, and `usermem` demand-pages from syscall context.

8. **`aarch64/src/syscall.rs` (`sys_create`, ~lines 1810–1811)**:
   - Comment claims: `"The donor's create-then-fail retry (the create/create race) is unreachable this era: syscalls are serialized."`
   - Reality: Syscalls execute concurrently across CPUs under SMP.

9. **`aarch64/src/platform/virt/pci.rs` (`virtnet_tx_post` section header, ~lines 1253–1255)**:
   - Comment claims: `"these and the IRQ handler are the state's two writers, mutually exclusive in TIME"`.
   - Reality: Under SMP, `virtnet_tx_post` on one CPU and `virtio_net_irq` on another CPU can run simultaneously and serialize through `VIRTIO_NET`'s `IrqSpinLock` (as `VirtioNetState`'s own doc comment notes).

10. **`aarch64/src/main.rs` (~lines 37–39)**:
    - Comment claims: `"The kernel-SIMD API (KernelSimd, with_simd, xor_fold16) has no production caller yet — the dev_exec boot self-test is its only one"`.
    - Reality: `aead_fault::commit_page` calls `fpu::with_simd` in production to materialize `BulkPage` segments.
