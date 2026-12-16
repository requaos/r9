# Kernel proposals K3 (wstat) and K4 (shared chan offset)

Status: INTERFACES APPROVED by owner 2026-12-16 with recommendations; each implemented diff still needs owner review before integration. Pre-existing gaps found by live desktop evidence; not caused by this milestone. Zero new syscalls. Each would be an isolated diff with owner diff review before integration.

## K3 — forward wstat to mounted servers (rename works)
Root cause: `wstat_chan` in aarch64/src/syscall.rs:1106 and x86_64/src/syscall.rs:1111 refuses every request. `Dev::wstat` (port/src/dat.rs:444) is never called; devmnt has no Twstat (msg codec already supports it, port/src/chan/msg.rs:142/700). Effect: guest `r9-rebuild install/build/switch/rollback` fail at the atomic staging rename; `mv`, `cp` fail. Server side already works: r9-9p serve.rs:589 handles Twstat, ramfs fs.rs:329 renames with EEXIST/permission checks.
Change:
- port/src/devmnt.rs (~+35): TWSTAT=126/RWSTAT=127, `Mnt::wstat(fid, stat)` (shape of Mnt::remove; fid not consumed), `pub fn wstat(c, stat)`.
- port/src/namec.rs (~+10): `wstat_chan(c, stat)` routes DEV_MNT → devmnt::wstat; other devices keep the explicit refusal.
- aarch64/x86_64 syscall.rs (~±4 each): forward to `port::namec::wstat_chan`.
- std overlay r9.rs: comment only.
Risks: rename onto existing name → EEXIST (Plan 9 semantics; r9-rebuild does not pre-create). std sends the full stat record back, not "don't touch" values (pre-existing std behaviour; could clobber concurrent mode/mtime changes). Local devices still refuse.
Tests: devmnt Twstat encoding + Rerror against scripted server; namec refusal for non-mnt; arch syscall tests updated; guest smoke: `mv` within ramfs, EEXIST case, r9-rebuild staging rename.

## K4 — share the file offset between dup'd/forked fds
Root cause: `Chan.offset` is a plain u64 (port/src/dat.rs:137); `Chan::dup` copies by value (comment ~:258 admits divergence after fork); `FdGroup::deep_copy` (port/src/fdgrp.rs:176) on fork; `op_done` (fdgrp.rs:124) writes back only to the caller's slot. Effect: `{echo aaaa; echo bb} >/tmp/x` → `bb\na`.
Change:
- port/src/dat.rs (~+25): `shared_off: Arc<AtomicU64>` in Chan; new chans create, dup/op_clone share.
- port/src/fdgrp.rs (~+10): op_ref loads shared offset; op_done stores only if changed (so a pread doesn't clobber a sibling's advance).
- direct offset readers: aarch64/x86_64 proc_mig.rs, port/src/devdup.rs (~±1 each).
Semantics: matches Plan 9 (one chan, one offset). Concurrent advances race last-writer-wins (acceptable for sequential shells; atomic add would need per-device changes). Migration snapshots record the shared value.
Tests: deep_copy shares advances; pread does not clobber; dup shares; guest smoke `{echo aaaa; echo bb} >/tmp/x` == `aaaa\nbb\n`.

## Common
Both change x86_64 kernel bytes → per standing rule (CORR-02 landed) green CI is the check; arm64 quick pass (tier-1 HVF+TCG, smoke, net-smoke, cpu on HVF) before integration. Run smoke after each.
