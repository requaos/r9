# Glaringly False Comments in `x86_64/src/` (W2-T1B Audit Log for Wave 4)

1. **`x86_64/src/fault.rs:109-111, 752`**
   - Comment claims `DIRECT_BASE - 1` (`0xffff_7fff_ffff_ffff`) is "the last user address".
   - Reality: Under 4-level x86_64 paging, canonical user virtual addresses end at `0x0000_7fff_ffff_ffff` (`(1 << 47) - 1`). `0x0000_8000_0000_0000 ..= 0xffff_7fff_ffff_ffff` is the non-canonical hole (accesses fault as `#GP(0)`, not user `#PF`).

2. **`x86_64/src/kstack.rs:21, 287, 375`**
   - Lines 21 and 287 state each kernel stack slot is "8 pages = 32 KiB" (`SLOT_BYTES` = 36 KiB = 4 KiB guard + 32 KiB stack), and line 375 states "16 B = 2 slots x (1 guard + 4 pages)".
   - Reality: `proc::KSTACK_PAGES` is `12` (`48 KiB` stack + `4 KiB` guard = `52 KiB` `SLOT_BYTES`), and line 375's test actually asserts `kstack_arena_bytes(2) == 2 * (1 + KSTACK_PAGES) * PAGE_SIZE_4K`.

3. **`x86_64/src/exec.rs:701-703`**
   - Doc comment on `exec_into` says "map text/data/bss eagerly, seed the two eager pages".
   - Reality: Text, data, and bss are demand-paged (`MEM-14`), and `seed_user_pages` maps `STACK_EAGER_PAGES` (64 pages = 256 KiB), not two pages.

4. **`x86_64/src/platform/q35/lapic.rs:96-97`**
   - Comment on `X2APIC_MSR_BASE` states "this driver does not emit IPIs yet".
   - Reality: `Lapic::send_icr`, `send_init`, `send_sipi`, and `send_ipi` in the same file emit INIT, SIPI, TLB-shootdown, and reschedule IPIs.

5. **`x86_64/src/platform/q35/pci.rs:2012-2013`**
   - Comment in `virtio_net_irq` states "x86_64 never sets dev_ip this phase".
   - Reality: `dev_ip` is enabled and active on x86_64 net profiles (driving `smoltcp` via `devip::note_rx_pending` and `timer.rs` `devip::stack::tick_check`).

6. **`x86_64/src/trap.rs:241-290`**
   - Prior comment claimed `intrregular` and `intrspecial` wrote a witness bit into `28(%rsp)` read into `%ebx` by `intrcommon`, which was completely absent from the assembly (`intrcommon` checked `cmpw $8, 19*8(%rsp)` instead, causing the `intrspecial` NMI/`#DB` `SWAPGS` bug fixed in W2-T1B). Note: W2-T1B implements the witness using callee-saved `%r12d` (clearing `19*8+4(%rsp)` so `Ureg.cs` stays clean), so the `%ebx` wording in that comment block should be aligned in Wave 4 if desired.
