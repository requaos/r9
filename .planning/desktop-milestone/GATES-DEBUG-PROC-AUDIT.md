# Gates audit: exit and segment lines under debug=proc

Since 1147b0ad (merged b4acf902) both kernels print `process N exited: "<status>"`
and exec's `exec: releasing N attached segment(s), keeping M` only when the
boot line carries `debug=proc`. That commit moved std-r9 (both arches),
std-suite (both), sd-r9 (a64), swap-r9 (a64), apex-smoke-a64,
bootstrap-vs-apex-a64 and churn-r9-x64. This audit covers every other gate
driver: gates/**/*.expect, *.tcl, *.sh, nix/gates/*.sh, nix/gates/*.py, and
the xtask serial checks in xtask/src/main.rs and std_upstream.rs.

The method:
- grep for `exited`, `process `, `releasing`, `segment(s)`
- cross-check every literal exit status in sys/src (`exits(b"...")`,
  `exits("...")` in C, rc `exit word`) against every gate pattern
- read the stages that follow output with no trailing newline (the glued
  case)
- check the post-pass counters

Fix rule: a gate that asserts a program's success or failure through its exit
status boots with `debug=proc`, using the 1147b0ad comment line. A gate that
only matched glued text gets a regex fix.

## Affected gates (fixed)

| Gate | file:line | Dependency | Fix |
|---|---|---|---|
| smoke-r9-net (a64) | gates/aarch64/smoke-r9-net.expect:249 | `stage meshscale {1process}` matched `cat`'s `1` glued to the next exit line. The guest now prints `1% ` | regex: `1(process\|%)` |
| smp-stress-r9 (a64) | gates/aarch64/smp-stress.expect:210 | `stage ring-done {ringtest ok}`. ringtest reports success only as `raw::exits(b"ringtest ok")` | bootarg: nix/gates/smp-stress-r9.sh appends ` debug=proc` to `R9_BOOTARGS` (default `aeadloop=1 debug=proc`). The kernel tokenizes on whitespace (`aead_loop::parse_boot_switch`), so the `aeadloop=1` token still stands |
| mesh-two-vm-l2 (a64, all six flake apps) | gates/mesh/two-vm-l2-b.expect:117 | `stage $client_id ringdone {ringtest ok}` runs on B/C whenever `R9_RINGTEST` is set, and the wrapper defaults it to `/arm64/bin/ringtest` | bootarg: nix/gates/mesh-two-vm-l2-a64.sh appends `debug=proc` to `R9_APPEND_B` after any `mesh_rekey_after=` value. The -dtb + `-append` path is the one the rekey leg already uses |
| sd-r9-x64 | gates/x86_64/sd-r9.expect:213 | fail-fast `-re {sdtest panicked\|sdtest failed}`. sdtest's no_std panic handler prints nothing and only exits `sdtest panicked`. Without the line, a dead sdtest becomes a stage timeout instead of "the program died" | bootarg: nix/gates/sd-r9-x64.sh makes `R9_ISO_APPEND` carry `debug=proc` (a caller's value is kept in front of it). This matches sd-r9 a64 |
| swap-r9-x64 | gates/x86_64/swap-r9.expect:140 | fail-fast `bigblock panicked` (the same no_std panic handler, `raw::exits(b"bigblock panicked")`) | bootarg: nix/gates/swap-r9-x64.sh `--append="palloc_max_frames=… zram=… debug=proc"`. This matches swap-r9 a64 |

## Confirmed unaffected

| Gate / checker | Why |
|---|---|
| std-r9 a64/x64, std-suite a64/x64, sd-r9 a64, swap-r9 a64, apex-smoke-a64, bootstrap-vs-apex-a64 | already boot with `debug=proc` (1147b0ad). std-suite's `\nprocess [0-9]+ exited:` is a progress count inside the wait loop, and it still sees those lines |
| churn-r9-x64 | 1147b0ad moved its per-exit count to the `churngate: heap exit` lines |
| smoke-r9 a64 sweep (`640 processes born and exited`) | counts `spawn` lines on their own lines, not exit lines. Without the interleaved kernel lines, each `spawn` stands alone more reliably |
| smoke-r9 x64, smoke-r9-auth-x64, smoke-r9-net-x64, tier1 a64/x64, services-r9, stress-r9, netsoak-r9, large-memory, legacy-9p, mem-pressure a64/x64, perfbench a64/x64/std, swap-tier2 a64/x64, drive-r9, cpu-r9, smp-stress-x64 (no ringtest leg), venti-scale-r9 | no stage, fail-fast or post-pass reads an exit status, `exited`, or the segment line. Their stage text comes from program output or rc `$status` echoes |
| venti-scale-r9 x64 `ventitest panicked\|ventitest failed` | already dead before 1147b0ad. ventitest is a std program that exits `1`/`2`, and its panics surface as `panicked at`, which is caught separately |
| mesh two-vm-virtionet, two-vm-l2-a, two-vm-discovery, cpu-session-a/b | `\n...` and `\n% ` stages follow output that is newline-terminated or redirected. A's script runs no exit-status leg |
| mesh-two-vm-l2 refused mode | matches `mesh: mount retry\|mount did not complete` and the server's `mesh: bootstrap refused` line, none of which is an exit line |
| nix/gates/desktop-evidence-qmp.py | its selftest includes exit lines only as noise that the `wctl=` parser must skip. It counts none |
| nix/gates/x64-venue-sig.py | `stack-spoof` is a triage cause annotation (`bad note stack`), not pass/fail. Without debug=proc it may name the cause less often |
| xtask boot-test markers (main.rs) | `all user processes exited` is unconditional. The `server died` netip-aan check only rejects, and today's Rust aan never prints that line |
| xtask std_upstream.rs `kernel_line` | skips `process ` lines as kernel noise. Their absence changes nothing |
| `exec: releasing … attached segment(s)` | no gate or checker matches it |
| rc fixture `exit <word>` statuses (netip-*.rc, churn-cats.rc) | every one is preceded by an echoed `netip: FAIL <stage>` (or the churn marker), and gates match the echo |

## Validation (host only, no QEMU)

- `bash -n` and `shellcheck` on the four changed scripts: clean
- tclsh: smoke-r9-net.expect is a complete script. `1(process|%)` matches
  `1% ` and `1process …`, and does not match the echoed `cat` line
- `nix flake check --no-build`: pass (aarch64-darwin)
- `cargo test -p xtask`: all suites pass
- Live boots: not run. The next smoke-r9-net, smp-stress, mesh-two-vm-l2,
  sd-r9-x64 and swap-r9-x64 runs are the proof
