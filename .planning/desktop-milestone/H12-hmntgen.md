# H12 — hmntgen /mnt wedge (investigation notes, 2026-12-16)

## Root cause (high confidence)
Process-model divergence, not a pipe/9P protocol bug. The Rust mntgen never daemonizes.

- r9 `sys/src/libstd_r9/examples/coreutils/src/cmd/mntgen.rs:223` spawns the 9P server as a *thread*,
  `:238` mounts the client end on /mnt, `:248` drops it, then `:249` `server.join()` blocks until the
  server sees EOF. The kernel mount holds the client end for the life of the mount, so EOF never
  comes and `hmntgen` never exits.
- Harvey `sys/src/cmd/mntgen.c:240` calls `postmountsrv()` and then `exits(nil)`. `lib9p/post.c:27`
  `_forker(postproc, s, RFNAMEG)` -> `lib9p/rfork.c:10` `rfork(RFPROC|RFMEM|RFNOWAIT|flag)`: the server
  is a detached child and the parent mounts (`post.c:53`) and returns.
- Callers rely on the exit: `xtask/fixtures/root/build/x86_64/root-tree/rc/bin/cpurc:199` and
  `auth-sweep.rc:192` `if($B/hmntgen /mnt){...}` (Harvey's own `rc/bin/cpurc:6` / `termrc:6-7` use
  `mntgen -s slashn && ...`). rc waits forever.
- Dump (x64fix/smoke-r9-cpu.serial.log:195-198; gate-auth.log:563-565): cpurc pid 7 blocked (await on
  hmntgen), hmntgen pid 19 blocked (thread join), "argv-less" hmntgen pid 20 parent=19 = the server
  thread blocked in pipe read for the next T-message. Mount itself succeeded (no devmnt error after
  pid 18's exit).
- History: hmntgen was the Harvey C binary until `2670fdad`/`8c1cda9f` swap(wave2c) (2026-12-12)
  switched auth.toml/cpu.toml (and services.toml) to `target/std/x86_64/coreutils.elf`. No composed
  x64 gate ran on the swap. So "pre-existing on main" == since the wave2c swap.

## K3 / K4
Irrelevant: no wstat on this path, and pipes have no offsets. The thread shares the fd table, but
the block is the join, not an fd race.

## Second bug, which shows once the first is fixed
`hkeyfs` maps to `auxtools.elf` (auth.toml:232, cpu.toml:249, services.toml:471) but auxtools has no
`keyfs` in `TOOLS` (`auxtools/src/lib.rs:33-79`) or in `cli::dispatch`. `canonical("hkeyfs")` is None,
then argv[1] `-m` gives "unknown tool" and exit 2, so the leg ends in FAIL keyfs / keysread instead of a wedge.

## Fix (userspace only, no port/src)
Follow factotum's pattern (`examples/factotum/src/main.rs:406-455`): while single-threaded, use
`unsafe { std::os::r9::fork(..) }`. The child does `rfork_self(RFNAMEG|RFNOTEG)`, drops the client end,
serves, and holds the `/srv` posting until EOF. The parent drops the server end, mounts
MAFTER|MCREATE, drops its posting copy, and returns 0. Then provide a real keyfs (or point hkeyfs at
the crate that has it).

## Tests
- Host: `scratchpad/h12/tests/wedge.rs` (cargo test, passes) shows that serve() over a socketpair answers
  Tversion/Tattach/Twalk and does NOT return while the client end is held (the wedge mechanism).
- Gate: services-r9-x64 (`hmntgen -s mnttest /mnt`, `hmntgen /rc`) should wedge the same way today.
  After the fix, expect cpurc KEYFS to move from a wedge to a FAIL until keyfs exists.

## arm64
Not affected: no arm64 manifest stages mntgen/hmntgen. The same anti-pattern (thread + join after mount) is
worth grepping for in other swapped servers.
