# UDP-CONNECT: net-smoke `TIMEOUT at stage: v6-udp-echo`

The failure: all 7 net-smoke jobs (arm64 and x64) on `ci/x64-venue-h16` at
1ad674d5 time out at `v6-udp-echo`. `dd -if /net/udp/1/data` blocks
forever. The local arm64 HVF run of the same commit (2 vCPUs) passes. This
was investigated without QEMU, from the CI step logs, the local log
(`scratchpad/qp3/net-smoke.log`), source reading and a host pin.

## Verdict

**Kernel bug, timing-dependent. The fix is in `UDP-CONNECT-kernel.diff`,
which needs owner approval.** `udp_read_data`
(`port/src/devip/proto.rs`, the block arm of the loop) never checks
`note_pending`. The `kill` note std posts to a thread at program exit wakes
the thread, but the read just blocks again. 1f14a506 added the probe to the
icmp and tcp reads only. icmp6 reads, `listen`, the `err` file and netlog
reads have the same gap.

Confidence: high for the mechanism. Every CI log shows the same signature.
The step that hands the DHCP conv's slot over to udpecho is inferred from
the code and the conv numbers, not observed directly.

## "connection in use" is a red herring

`echo: write error: connection in use` comes from the **v6 TCP** leg
(`gates/*/smoke-r9-net.expect`, `echo connect ::1!7 >[1=4]` on a tcp conv
that is already connected). `ctl_connect` refuses because the state is not
Idle (`proto.rs:255`). That is the expected Harvey behaviour. The stage
after it, `v6 tcp unbracketed ok`, passes on the existing connection. The
same line appears in the **passing** local log (line 1097). The v6 UDP
connect itself succeeds: the log prints `devip: udp connect [::1]: the
bracketed dial text`.

## The chain

1. **DHCP leg.** `ip/ipconfig ether /net/ether0` (H13, 7b3b6ee9).
   `NetDhcpTransport::on`
   (`sys/src/libstd_r9/examples/nettools/src/ip/dhcp.rs:430-456`) announces
   `udp *!68` in headers mode on conv 0. It spawns a reader thread (pid 29 on
   x64) that blocks in `read` on `udp/0/data` for good.
2. **ipconfig exits.** The std overlay's exit
   (`overlay/.../sys/pal/r9/os.rs` `end_from`, 9e357f85) posts `kill` to the
   thread and waits up to `END_LIMIT` (250 ms). `push_note` readies the
   blocked thread (`x86_64/src/proc.rs:4632`), but `udp_read_data` loops
   straight back to `block` without checking for the note. The thread is
   still alive when the wait runs out. `release()` then closes every
   descriptor in the shared fd table, including the data fd the thread is
   reading. r9's `sys_close` → `close_chan` → `devip::close` runs
   `conv_close` even though a sibling's read is in flight. The conv's
   `inuse` drops to 0 and slot 0 is reset (`close_reset`). The thread is
   woken, finds an Idle slot with no socket and blocks again **on slot 0**.
   It is now a zombie reader of the slot.
3. **netip-loopback.rc.** `ip/udpecho &` clones udp. `first_free` hands out
   slot 0 (inuse 0). udpecho announces `*!echo`, port 7 (the passing log
   shows `PROBE-V6-UDP-REMOTE ::1!7`), in headers mode. udp/0 now has two
   blocked readers: udpecho and the ipconfig thread. The v4 client takes
   conv 1 and udpecho wins the v4 datagram.
4. **v6 UDP leg.** The client clones conv 1 again (hence
   `dd -if /net/udp/1/data`) and sends `PROBE-V6-UDP` to `[::1]!7`. This
   time the **ipconfig thread** wins the recv on udp/0's socket. It returns
   to user mode and the pending note finally acts: in every failing log,
   `note: pid 29 has no notify handler` / `process 29 exited: "kill"`
   appears about 1 s after the v6 connect. That pid is the arm64 run's 32.
   udpecho never sees the datagram, so nothing is echoed and `dd` blocks.

This is timing-dependent: who arms the recv waker last, and who runs first
on the wake. That explains the local HVF pass (pid 32 never exits there)
against the CI TCG failure on both arches.

## Bisect attribution

- No single commit introduced it. The kernel gap (no note probe in
  `udp_read_data`) dates from 9de69c78, and 1f14a506 fixed only icmp and
  tcp.
- It was exposed by H13 (7b3b6ee9 / merge e4ea190a), the first udp user
  with a reader thread, combined with 9e357f85's exit (kill, then close
  everything after 250 ms). CI also reached this stage for the first time.
- Ruled out: H20.7 `bound`/`first_free` (0f757969). `bound` is only set for
  ipifc, and the slot is handed out correctly once `inuse` is 0. K4 shared
  offsets (e37fca4d) are not involved. H23 fd table (540489a0) only matters
  in that the family shares one table, which predates it. The fixtures'
  ctl sequences are correct.

## Harvey comparison (read-only)

- Harvey's `qread` sleeps interruptibly: `postnote` wakes the sleeper and
  the read raises `Eintr`. That is the behaviour the diff restores for
  every devip blocking read.
- Harvey's `sysread` holds its own chan reference (`fdtochan` increfs), so
  another thread's `close` only decrefs. `closeconv` runs at the last
  `cclose`, after the read returns, so a slot is never reset under a
  blocked reader. r9's `close_chan` dispatches `devip::close` on every
  fd close. **Follow-up, not in this diff:** it should run only on the
  last reference, as Harvey does, or a reader should notice that its slot
  was reset and read EOF. With the note fix the ipconfig thread dies
  inside the 250 ms window, so this failure no longer reaches that path.
  A thread that ignores the note window (for example, the note arriving
  while it is mid-syscall elsewhere) still could.

## The fix (`UDP-CONNECT-kernel.diff`)

- `port/src/devip/proto.rs`: the `note_pending` → `Err("interrupted")`
  probe before blocking in `udp_read_data` and `icmp6_read_data`.
- `port/src/devip.rs`: the same probe in `listen_open` and `err_read`.
- `port/src/devip/netlog.rs`: the same probe in the netlog `read`.
- `port/src/devip_tests.rs`: the stub `note_pending` hook reads a
  `NOTE_PENDING` flag (reset per pin). New pin
  `udp_blocked_read_is_interrupted_by_a_note` replays the DHCP conv shape
  (`announce *!68`, `headers`, then a blocked read with a note posted from
  inside the park). The stub block hook now asserts that no reader parks
  while a note is pending.

Verification (Darwin arm64 host): the pin fails without the udp hunk
(`blocked with a note pending`) and passes with it. The full diff passes
`cargo xtask test` (exit 0, 171 suites ok) and `cargo xtask clippy`
(exit 0, no warnings on the changed lines). The diff was applied, tested
and reverted, so `port/src` is unchanged in this commit. To apply it:
`git apply .planning/desktop-milestone/UDP-CONNECT-kernel.diff`.

No userspace or fixture change is needed. Optionally, ipconfig could avoid
the thread altogether (a bounded read with a timeout on the data fd), but
std's exit discipline is correct once the kernel honours the note.
