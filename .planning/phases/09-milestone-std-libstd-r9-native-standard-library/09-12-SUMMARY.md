# Plan 09-12 — `std::net` over the kernel's conversations: summary

2026-12-05.  `std::net` works on r9: `TcpStream`, `TcpListener` and `UdpSocket` are
conversations of the kernel's ip device (ip(3)), reached through the floors and nothing
else.  The plan was executed in three pieces and landed whole the same day, at the owner's
word ("Please land the kernel fix"); all of it is on `main`, and none of it is pushed:

- **The std half** — the RED (`354033e`), then the backend (`1be878c`).
- **The kernel half** (`b9da6f6`): the plan found two defects in the kernel, each observed in a
  held guest before it was touched.  `port`'s rule is that a kernel change is shown as a diff
  and lands at the owner's word; the diff is `09-12-DEVIP-LOST-WAKE-DIFF.patch` (it applied
  to `main`'s tree before the landing), the readings `09-12-KERNEL-RED.log`.
- **The leg** (`6e1e3fa`): the std gate's 4i and the docs.  It lands after the kernel half,
  because on the kernel before it nettest's fifteen checks do not always end (K1 below: by
  the image, one boot in two, in three and in fourteen — and for the hunt image, five in
  ten).

The landing kept the kernel commit's hash (`main` was replayed onto its branch) and the
RED's; the backend, the records and the leg have new ones (`2e0376e` became `1be878c`,
`6546356` became the records' commit, `55d9489` became `6e1e3fa`).  STD-03 is ticked and the
roadmap's 09-12 checked on the landed tip, verified from a clean worktree (Verification, the
last paragraph).

## What was built

Two files under `sys/src/libstd_r9/overlay/files/std/src/sys/net/`, both
`#![forbid(unsafe_code)]`, neither a floor, and two more dispatch arms in
`xtask/src/std_overlay.rs` (twenty-six edits now: `sys/net/connection/mod.rs` and
`sys/net/hostname/mod.rs` take an r9 arm before the uefi one).

**`connection/r9.rs`** (999 lines) — the backend.

- *Where the kernel's network is.*  `/net/<protocol>/clone` when the name space has it,
  and the kernel's own `#I0` when it does not.  The chain image every std gate boots has
  no `bind` ("can't exec") and attaches nothing at `/net` ("does not exist"), so a program
  that finds no `/net` is not refused for it: both names reach one kernel table, and a
  socket keeps the name it was made by.
- *A conversation.*  `clone` opened read-write makes one; its descriptor is the ctl, and a
  read of ctl is the conversation's number in plain decimal, with no newline.  `N/local`
  and `N/remote` are the addresses as `%I!%d`, the kernel's unbracketed dial text in
  either family, and a ctl write is cut at 63 bytes and split on blanks — a dial text is
  never longer.  A stream keeps the data file alone and opens the ctl by its number for
  the verbs it needs (`close`, `ttl`, `hangup`); its last descriptor going closes the
  conversation — for TCP gracefully, the FIN after the queued bytes.
- *TCP.*  A listener is `announce <port>` (any address) or `announce <addr>!<port>` (the
  machine's own only, so an unspecified address is the bare form); `accept` opens
  `N/listen`, which hands back the new conversation's ctl.  A connect is
  `connect <ip>!<port>`, and the write answers when the handshake does: "connection
  refused" in the kind, or "connection timed out" at the kernel's own 120 s.  The kernel
  builds its TCP without Nagle's algorithm and without delayed acknowledgements, so
  `nodelay` is true and always was.  A shutdown of the write side is the ctl's `close` —
  and once it is written the read side ends too, after what the kernel has buffered;
  `Shutdown::Both` writes `hangup`, and the read half alone is refused.
- *UDP.*  Every socket is announced in `headers` mode, each datagram carrying the kernel's
  52-byte header (the remote, local and interface addresses in 16 bytes, v4 mapped; the
  two ports big-endian).  `connect` is the std's own: the destination remembered in three
  atomics, published release and read acquire; `recv` is not answered another sender's
  datagram, and `send_to` goes wherever it is told.  The kernel's `connect` verb is not
  used — it makes a conversation point-to-point for good.
- *What is refused.*  A verb the kernel has no word for is `Unsupported` with the reason
  in the message, never accepted and never ignored: non-blocking (there is no mode and no
  poll); the timeouts (a TCP read answers a posted note with "interrupted", so a read
  timeout is buildable and is not built — and the UDP read, the TCP write, the connect
  and the accept have no such arm); a connect's deadline shorter than the kernel's; peek;
  linger on; the read half of a shutdown; a listener that takes v6 alone; broadcast and
  the multicast knobs (the kernel records a membership on a conversation connected to its
  group, which a bound socket is not).
- *No name is resolved.*  The kernel has no resolver; a literal address never asks, and
  a name is refused.

**`hostname/r9.rs`** (39 lines).  `std::net::hostname` reads `#c/sysname` (cons(3)) and
answers `r9` while the kernel's console has no such file — every boot says so at `init`.
Its public door, `std::net::hostname`, is unstable upstream (`gethostname`): nothing
written with ordinary std reaches this yet.

**`nettest`**, the leg's program (`sys/src/libstd_r9/examples/nettest`, 565 lines, fifteen
checks, the image's ninth r9-built member and its seventh with std): the echoes over v4
and v6 in lockstep with the addresses mirrored and `shutdown(Write)` the peer's end of
file; 64 KiB through a write to a reader that only drains; one listener taking two
connections in turn; a clone; the refused connect; the options the kernel has; a datagram
truncated and the whole one after it; eight datagrams in flight and a burst of thirty-two
measured behind a barrier — on the heap, for the reason under "The std gap" below; and
the two refusals, a verb the kernel has no word for and a name where an address belongs.
Two lines are measurements, not checks: the time to live as the kernel builds a stream
(255), and how many of the burst arrived before any was read (8 of 32 — the kernel's UDP
socket holds eight datagrams).

### The plan's must-haves, each to where it stands

| The plan said | Where |
|---|---|
| `TcpStream::connect` (clone, the number, connect on ctl, data for I/O, local and remote for the addresses) | `dial`, `TcpStream::connect`; `local_addr` and `peer_addr` read `local` and `remote` |
| `TcpListener::bind` and `accept` (announce, the listen open, remote for the peer) | `listen`, `TcpListener::accept` — the new ctl's `remote` is the peer |
| `UdpSocket` (bind or announce, headers mode, `send_to` and `recv_from` on the 52-byte header) | `bind` clones, announces and writes `headers` to the ctl; the backend writes and reads the header |
| shutdown, close and hangup on ctl | `Shutdown::Write` writes `close`, `Shutdown::Both` writes `hangup`; the last descriptor's close closes the conversation |
| Dial text is the kernel's for IPv4 and IPv6; literals resolve, names are refused | `ToSocketAddrs` is upstream's; its one hook here, `lookup_host`, refuses — a name is `Unsupported` |
| Addresses parse from `local` and `remote` into `SocketAddr`, v4 and v6 | `parse_address`: the kernel's `%I!%d`, split at the `!`; a colon in the address makes it v6 |
| The gate leg: a listener and a client in one guest, v4 and v6, TCP and UDP with the headers mode | `gates/x86_64/std-r9.expect`, leg 4i — over the loopback venue through `#I0`, not the net gates' slirp ("What differs") |
| No non-blocking assumption: a blocked read is a thread, not a poll | every read and write is a blocking conversation; `set_nonblocking(true)` is refused |

## The RED, kept

`354033e` and `09-12-RED.log`: on the tree before the plan, `nettest`'s first check
ends `bind: operation not supported on this platform` — `std::net` was `std`'s
`unsupported` backend.  The same log holds the venue as the guest printed it: `#I0`'s
ipifc cloned by `cat '#I0/ipifc/clone'` (which prints `0` and no newline), the loopback
medium bound, 127.0.0.1/8 and ::1 added, `#I0/ipselftab` read back.

**A correction to that log.**  Its header says the `=` a typed line carries is
mis-delivered by the console path, "plan 09-01's first finding, met again here".  That is
wrong, and the std gate's own header has said so since 2026-12-01: in Plan 9's rc `=`
ends a word, and `echo ab=cd` is a syntax error of the shell's own, in one write and
character by character alike, and from `rc -c` which never touches the console.  The
console delivers every character intact.  The log is kept as it was committed; this
paragraph is the correction.

## Findings for the kernel

Both were observed before either was touched.  The readings, the method and the raw gdb
output are in `09-12-KERNEL-RED.log`.

### K1 — a lost wake in devip's blocking loops (observed)

*The observation.*  nettest's fifteen checks did not always end.  On `main`'s kernel, with
no kernel byte changed: the marker-free image hung in 1 boot of 2, the coarse-marker image
in 1 of 3, the fine-marker image in 1 of 14, and the hunt image (a 1 MiB echo, which
exercises the window hardest) in **5 boots of 10** — its first five in a row, at rounds
0, 192, 0, 48 and 800 of the echo.  Two checks hung: `tcp-echo-v4` twice (at its start,
and after round 16) and `tcp-try-clone` once.  A held guest (hold-c boot 8), read through
the gdb stub:

```
pid 16  Blocked  port::devip::proto::tcp_read_data + 1637   <- devip::read <- sys_pread
        (the server thread of tcp-try-clone, in read_to_end on the accepted stream)
tcp conv 2: Connected l=127.0.0.1!33706 r=127.0.0.1!59283 sock=Some(1) waiters=[16]
NET_WAITERS pids=[16]   PENDING_WAKES pids=[]
socket handle 1 (the accepted stream): state=CloseWait rx_len=0 rx_fin=true
socket handle 131 (its peer, the client): state=FinWait2, in the linger list
```

The peer's FIN is received and the buffer is empty.  The same loop's own EOF arm
(`!may_recv()` → `Ok(0)`) would have answered at once; the reader is asleep on what is
there.

*The mechanism.*  Every blocking loop in devip ran probe → drive → **re-probe → register
the waker → block**.  smoltcp 0.14.0's wakers are one-shot and edge-fired by the producer
alone: `WakerRegistration::wake` *takes* the waker (`self.waker.take().map(|w| w.wake())`),
and the producers fire it at an event — `socket/tcp.rs` at 2246 on received data and at
1429 on a state change, `socket/udp.rs` at 532 on a datagram.  Nothing re-fires one for
what a socket already holds.  So a delivery that the other CPU's drive lands **between a
loop's re-probe and its registration** wakes nobody: the waker slot it fired was empty,
the waker is registered a moment later, and the thread sleeps with the data in the socket.
At `-smp 2`, one CPU's syscall drives the stack while the other sits in that window.

*Why nothing rescued it* is K2.

### K2 — x86_64's net sweep was handed the tick count against a deadline in milliseconds (observed)

The same held guest: `NET_DEADLINE = 0x1bbc0` (113,600), `TICKS = 48442` read 484 s after
the boot — the 100 Hz tick count, ten milliseconds each — and `STACK_DEBT = 0`: no wake
recorded.  devip's clock is `timer::millis()` since 2026-11-29 (`instant_to_ticks` is
`at.total_millis()`), but `x86_64/src/platform/q35/timer.rs` handed `tick_check` the tick
count (`prev + 1`).  `tick_check(now)` returns while `now < deadline`: the sweep fires
when the tick count reaches the millisecond deadline — 1136 s after boot, ten times late.
In that guest the deadline had been due 370 s before the reading, three TimeWait sockets
whose Close timer expired at 113.6 s were still in the linger list, and pid 16, in
`NET_WAITERS` the whole time, was never swept.  The 2026-11-29 fix corrected the clock the
stack reads and left the number the sweep is handed.  aarch64's tick is 1 ms, so its tick
count is that clock already and it is right.

### The fix (the kernel half, `b9da6f6`)

*The rule — THE BLOCK SHAPE, in `port/src/devip/proto.rs`'s module header.*  A loop
registers its waker and **then** looks, both under the waker's own STACK lock: what lands
after that critical section fires the waker just registered, and the arch's `wake_pending`
makes the block return at once.  The look is each loop's own predicate — the one its top
acts on — so a true answer is answered, and never asked again.

- **Five loops ask their own predicate, which is exact**: the ICMP and ICMPv6 reads
  (`can_recv()`; the top's `recv()` delivers), the TCP read (`can_recv() || !may_recv()`;
  the top's two arms are data and EOF), the TCP connect (`Established | Closed`; the top's
  two returning arms), and the TCP write (`may_send() && can_send()`; TCP's `can_send` is
  the buffer's room in bytes).
- **Three writes ask by doing the send itself under the lock** — the ICMP, ICMPv6 and UDP
  writes.  Here the library has no predicate to ask: a packet socket's `can_send()` is
  `!metadata_ring.is_full()`, the packet *count* alone, while `enqueue` also refuses for
  want of payload bytes, and the send waker fires only when the device *takes* a packet.
  A question of the count would send the loop round and round, driving, while a socket
  with a free slot was short of bytes — a busy wait where `main` slept.  So the
  registration is followed by the send: sent, and the loop is done; not, and it sleeps.
- **The UDP read asks two more, under the table lock it already holds**: a datagram
  already queued for the conversation (a drain on another CPU queues one and wakes the
  conv's waiters, none registered yet — the same window by a second door), and a datagram
  on the socket that feeds it *that the drain will move* (`udp_rx_drain` empties a feeding
  socket only while its announcer is an announced conv out of headers mode — its own test,
  and it runs under that lock).  A feeding socket the drain passes over — an announcer's
  slot since given to another conv — keeps what it holds, and a question that said "ready"
  of it would never let the reader sleep: of such a socket the answer is no.
- **The listen open** (`port/src/devip.rs`) drives after its arming and pops the pool
  again: a handshake another CPU's drive completed between the pop at the loop's top and
  the arming fired no waker of ours.
- **The sweep** (`timer.rs`) is handed `millis()`.

No `unsafe` was added or moved; the three files hold the blocks they held.

*What is proved by a red and what is by construction.*  The hang the hunts model is a TCP
read's (`tcp-echo-v4`, `tcp-try-clone`), and that site's fix has its red: 5 hangs of 10
before, **none in 96 boots after** — four trees of 24 that carried it.  The other sites
close the same window by the same reading of the same library, and the gates that exercise
them are green — the net-smoke gates' ping and UDP echo, nettest's UDP — but **no hang was
ever observed at any of them**; they are fixed by construction.  The UDP read's two extra
questions are reached only by a conversation with an announcer — a Plan 9-style UDP
listener read through its spawned convs.  nettest makes none (its sockets are in headers
mode, conversations of their own); whether the net-smoke fixture's server does, I did not
read.  By construction, too.

*What a first form was, and why it was set aside.*  The first shape asked `can_send()` at
the three packet writes and `can_recv()` of the feeding socket alone.  It was verified
green — 24 of 24 hunts and 18 of 18 gates — and then read against the library, which
showed the four questions above were not exact: each could send its loop round for ever
where `main` slept.  It was never committed.

### Not fixed, and why

- **A UDP conversation whose announcer is gone** (closed, its slot reused) is never fed
  again: `udp_rx_drain` drains by the announcer's id.  The fix makes such a reader sleep
  quietly, as it did; it does not make it receive.  Pre-existing, by the code; not
  observed.

## Verification

**The std half (`2e0376e` before the landing, `1be878c` on `main`)**: `cargo xtask check`, `clippy` and `test` green (the
host suites 1,598 passed, 0 failed, 4 ignored; the overlay's lints clean); the image built
with the std and without a warning; the std gate's 146 stages under KVM; nettest's fifteen
checks in 12 boots of 12 under the kernel branch's first build.  On `main`'s own kernel the
same program passes and, in about one boot of ten, a read sleeps past its wake — K1.

**The kernel half (`b9da6f6`)**, on the tree committed:

- CI's legs: `cargo xtask check`, `clippy`, `clippy --arch aarch64 --config virtshell`,
  `clippy --arch x86-64 --config q35cpu`, `build --arch aarch64 --config virtshell` and
  `test` green.  Clippy's warnings as sets of (message, path) against `main`'s own three
  legs run the same day: identical — 100, 132 and 116, as `main`'s — on each of the three
  legs.
- The devip host tests: 72 passed.  rustfmt with the repository's config: no drift line
  added (`devip/proto.rs` 26 hunks → 17 — the nine rewritten registrations were drift).
- The kernel built with 0 warnings; and the commit built again from a clean worktree is
  the same kernel — `.text`, `.rodata` and `.data` byte for byte — as the one the hunts and
  the gates ran (only the store path's name differs, `b9da6f6` for `wip`).
- **The hunt series**: nettest's hunt image, 24 boots under KVM.  `main`'s kernel, 5
  hangs of 10.  This tree: 24 boots of 24, no hang — and 24 of 24 on the build before the
  commit's last lint fix, which is byte-identical to it in `.text`, `.rodata` and
  `.data`.
- **The gates** (from the kernel's worktree, 12 under KVM and 6 aarch64 under TCG —
  net-smoke in six forms, smoke, std, smp-stress, mem-pressure, auth and smoke-release;
  net-smoke, smoke, cpu, tier1, smp-stress and mem-pressure): 18 green of 18.
- **K2 under the fix**: a quiet guest read through the stub, 30 s after nettest passed,
  shows the sweep's debt recorded — `STACK_DEBT = 1` with `NET_DEADLINE = 0x2846`
  (10,310 ms: a TimeWait socket's expiry seen passed, where `main`'s kernel would have
  waited for 103 s of ticks).  On `main`'s kernel the same reading was
  `NET_DEADLINE = 113600`, `STACK_DEBT = 0`.

**The leg (`55d9489` on its branch, `6e1e3fa` on `main`)**, in the integration worktree: the std gate's 174 stages under
KVM in 2 runs and under TCG in 1 (146 before the leg; 28 added — the venue's 8, the
banner, the fifteen checks, the two measurements read by shape, the pass and the prompt),
the time to live 255 and 8 of the burst's 32 in each; `cargo xtask check`, `clippy` and
`test` green (1,598 passed, 0 failed, 4 ignored).

**The landed tip (`6e1e3fa`)**, from a clean worktree at `main`'s tip: `cargo xtask check`, `clippy`
and `test` green (1,598 passed, 0 failed, 4 ignored), and the std gate's 174 stages under KVM
twice and TCG once — the time to live 255 and 8 of the burst's 32 in each.

**Not run**: CI — nothing of the plan is pushed.

## The stress after the landing (2026-12-05)

At the owner's word ("if there is still a hang in the TCP-read site I would like it fixed")
the kernel's TCP was stressed past what the leg shows, and **three defects were found where
the fifteen checks see none**.  Each was read in a held guest before it was touched; each has
a host pin that was red on the tree before its fix; the three fixes are three commits on the
branch `plan-09-12-tcp-stress-fixes` (`194987d`, `12440e3`, `8ba6085`, over `main`'s
`b327747`), shown to the owner as one diff — `09-12-TCP-STRESS-FIXES-DIFF.patch`, five files,
all under `port/`, applying to `main`'s tree — and **none of them is on `main` or pushed**:
`port`'s rule is that a kernel change lands at the owner's word.  The readings and the red
runs are `09-12-STRESS-RED.log`, its lines copied from the raw files.

**The stress.**  `tcpstress` is a scratch program (`target/`, never a member of the image):
six modes on the loopback venue, each ending in one `PASS` line or a `FAIL` that names the
iteration — a boot that ends in neither is a hang.  `close`: n connections, the server
writing and closing at once, the client reading to its end.  `ephemeral`: as `close`, with a
listener of its own per connection, so no four-tuple repeats while an old one lingers.
`ping`: n round trips on one connection.  `flood`: n chunks of 64 KiB through blocking
writes.  `two`: n rounds of two readers blocked on one stream, then data and the peer's
close — both must return.  `udp`: n datagram round trips.  The guest is `-smp 2` under KVM,
with TCG legs as CI runs them; a boot that went silent was held under the gdb stub and read.

### S1 — a connect on a reused local port lost its four-tuple to a lingering socket (observed)

One connect in about 350 took 15.3 s where the rest took under a millisecond, on the kernel
with K1 fixed.  The local-port picker reads the conversation table, and a closed
conversation's socket is gone from it — it lingers in the core for ten seconds in TimeWait.
A port handed out again in that time made a four-tuple the old socket still held, and
smoltcp hands a segment to the first socket whose four-tuple matches: the old one dropped the
bare SYN ("expecting an ACK"): the new connection's SYN and three retransmissions (1 + 2 + 4 +
8 s) went that way, and the fourth landed once the old socket had aged out.  **The fix:** the connect removes the lingering sockets of its own
four-tuple from the set and the linger list — nothing owns them — matching the tuple in
*either* orientation.  The first form looked one way round: its pin passed (that side closing
first) and the guest went on stalling — seven connects of 2,300 past ten seconds at 107 s —
because on the loopback the socket that lingers is the called side's, a remote peer's would
be in its own kernel, and the first pin had modelled a remote peer.  A second pin scripts the
called side.  **Not covered:** a remote peer that closed first keeps its socket in its own
kernel, where no connect of ours reaches it; every gate's venue is the loopback.

### S2 — a wake reached one waiter of a conversation, not every (observed)

A single reader is clean: 40,000 connects, writes, closes and reads over two boots; 600,000
round trips over three; 256 MiB of blocking writes over two; 600,000 datagrams over three —
every read under ten milliseconds.  Two readers on one stream are not: in two boots of two the
first never returned (`two`, at round 0: "a reader never returned (first: false, second:
true)").  The bridge's contract says the conversation owns its waiter set, but the wake went
to the one pid a `WakeSlot` holds — the last waiter to arm it; the second reader displaced the
first and slept.  **The fix:** a slot carries the conversation's key beside the pid, the bridge
records the conversation as it fires, and `drive_stack` wakes every waiter of each recorded
conversation once the guard has dropped; each of the ten arming sites names its conversation.
**What it costs:** a reader and a writer blocked on one socket now wake each other, and the
one with nothing to do drives, re-probes and sleeps again.

### S3 — a connect whose peer had closed already slept to its deadline (observed)

On the kernel with S1 and S2 fixed, `ephemeral` went silent in **two boots of twenty-five** —
at i=6500 of one and i=16500 of another, one connect in about 240,000 (and once before, on
the first form of S1's fix, at i=9500): no FAIL, the driver's timeout.  Held guest: the client
in `tcp_connect_wait`; its socket CloseWait with the server's 777 bytes unread and its FIN in;
the server's socket FinWait2 in the linger list; the server thread in its next accept, on the
next listener's port.  The wait ended on `Established` (or `Closed`) alone.  On the loopback
the called side is woken by the SYN and runs on the other processor, and rarely its write and
its close land before the connect looks again: the socket is past `Established`, the look
called that "progress", no later segment ever comes, and the connect slept to its own
deadline — "connection timed out" at 120 s, the stream's bytes in the socket all the while.
**The fix:** the handshake's being over is a fact the connection keeps — `tcp_handshake_over`
is every state but Closed, Listen, SynSent and SynReceived; the connect's two looks use it,
and so does the accept pop's bookkeeping.  **Not covered:** a socket that reached Closed
*after* the handshake (the peer's reset inside the same window) is still read as the refusal;
not observed.

**A reading withdrawn.**  The first reading of S3's guest counted 4,054 sockets in the core's
set against one listener's 128 and said thirty accept pools had leaked.  It was wrong:
smoltcp's set keeps the holes of removed sockets for reuse, and 4,054 was the TimeWait
population's high-water mark.  The dump prints live sockets alone — 130 — and the two that
mattered were among them: the FinWait2 and the CloseWait, their sequence numbers each other's.

### Verification of the three (tip `8ba6085`, from a clean worktree)

- CI's legs green; the host suites 1,603 passed, 0 failed, 4 ignored (five pins more than
  `main`'s 1,598); the devip host tests 77 passed; clippy's warnings as sets identical to
  `main`'s on the three legs (100, 132, 116); no rustfmt drift line added; the kernel built
  with 0 warnings.
- **The stress on that kernel:** under KVM `two` 6 boots of 6 (300 rounds each), `close` 6 of
  6 (20,000 each), `ephemeral` 2 of 2, `ping` 3 of 3 (200,000 each), `flood` 2 of 2, `udp` 3
  of 3; under TCG `two` 2 of 2, `close` 1 of 1, `ephemeral` 1 of 1 — no FAIL line, no boot
  that did not end.
- **The hold loop:** `ephemeral`, 20,000 connects a boot, every boot under the gdb stub and
  to be held and read if it went silent — **40 boots of 40 passed, none held** (800,000
  connects), against two silent boots of twenty-five before S3's fix.
- 18 gates green (17 in the batch; the std gate in it was killed by a cleanup meant for
  another worktree's — the same driver's name in a process pattern — and passed alone after
  it, 174 stages); the quick gate as CI's job runs it: PASS in 232 s.

**Method, learned here.**  A pin passes by orientation (S1): a model of one side of a
connection proves that side; the loopback has both in one kernel, and a pin must script each.
A "hang" read before its deadline (S3): both captures were taken inside the 120 s the connect
would have waited — the defect ends in a FAIL line the driver's shorter timeout never let it
print.  A dump prints what its filter keeps: a count that disagrees with a listing is the
listing's fault until the reader has read the filter.  And a full host suite is not a filtered
one — the RFSTACK plan's kernel half, verified the same evening by filters, had two test
faults that only `cargo xtask test` whole found.

## The std gap: a scoped thread cannot share its spawner's stack

*Observed, deterministically.*  nettest's burst check put a `Barrier` on the main thread's
stack and lent it to a scoped thread that was to signal "all sent".  In a held guest both
threads were in `Barrier::wait` → `futex_wait`, each parked on a rendezvous tag of its own
(tags 9 and 10), each having counted a barrier from 0 to 1: **two barriers**.  A thread is
forked `rfork(RFPROC|RFMEM|RFNOWAIT)`, and `x86_64/src/proc.rs`'s `rfork_clone` says what
that means: "with RFMEM the Data/Bss pages SHARE the parent's physical pages …
Stack/Tos/Text stay fresh copies".  The thread's copy of the spawner's stack holds a copy
of the local; the two never meet.  std's own `thread::scope` machinery is an `Arc` on the
heap, so scope itself works, and a thread borrows the heap and the statics as upstream
means it to; a borrow of a local of the spawner's stack is a copy the thread never sees.

The kernel does what its comment says; this is a gap between `std::thread::scope`'s
contract (`F: 'scope` — the closure may borrow from the caller's stack) and the
platform's fork.  It cannot corrupt anything (the copy is the thread's own); it gives
wrong answers, silently.  The test puts its barrier on the heap; the overlay's README says
the rule in its Threads paragraph.  Closing it in the backend would mean copying the
scope's borrows or the spawner's stack sharing — the kernel's RFMEM semantics are the
owner's to change or the std's to document; **the owner's call**.

*Closed the same day at the owner's word ("The std gap needs to be closed in the kernel"):
plan 09-16, `RFSTACK` — the fork shares the spawning thread's stack pages and starts the
child on the stack of its own.  The kernel half is on its branch with its diff
(`09-16-SUMMARY.md`), waiting for the word to land.*

## Decisions taken (each reversible)

1. **`/net` or `#I0`.**  A socket is made under `/net/<protocol>` when the name space has
   it and under `#I0` when it does not.  The alternative — refusing without `/net` —
   would make every std program on the chain image fail at its first socket.
2. **The timeouts are refused, not built.**  `set_read_timeout` on a TCP stream is
   buildable today (the kernel's `tcp_read_data` answers a posted note with
   "interrupted"); it is not built, because the UDP read, the TCP write, the connect and
   the accept have no such arm and a half of `std::net` with timeouts is a trap.  The
   reason is in each `Unsupported` message.
3. **A connect's deadline shorter than the kernel's 120 s is refused**, since the kernel
   has one deadline for a connect and no way to shorten it.
4. **A UDP socket's `connect` is the std's own** (three atomics), not the kernel's
   `connect` verb: the kernel's would fix the remote for the conversation for good, which
   `std::net` does not mean.
5. **`std::net::hostname`** is built and unreachable: its door is unstable upstream.
6. **The leg's venue is the loopback bound through `#I0`**, set by the gate itself (the
   plan's must-have says "the net gates' slirp"): the chain image has no `ip/ipconfig` and
   no rc script for it.  The addresses are 127.0.0.1 and ::1; a slirp leg is plan 09-14's
   with aarch64.
7. **The two measurements are read by shape and printed**, not judged: the time to live
   and the burst's count are the kernel's to give.
8. **STD-06 stays unticked for its allocator half** (carried from plan 09-10: large
   buffers through `segattach` were never built — the owner's to build or retire).
9. **The three stress fixes wait on their branch** (above).  They are kernel changes, and
   each was shown red first; the diff is one file in this directory.  Landed together at the
   owner's word, they keep their hashes.

## Limits, recorded

- 16 conversations per protocol (`port/src/devip/conv.rs`, `NCONV`): a program with more
  sockets than that is refused by the kernel's own words.  The leg opens few; nothing in
  the suite measures the cap.
- A UDP socket holds 8 datagrams (`UDP_RX_META`) in 64 KiB; the burst measured 8 of 32.
- A ctl write is cut at 63 bytes.
- No `std::os::fd`: a socket's descriptors are the backend's own.  (`OwnedFd` still waits
  for the plan that needs it — pipes did not, nor did sockets.)
- No name resolution, no non-blocking mode, no poll, no timeouts, no keepalive: the
  kernel's `keepalive` ctl verb has **no door in `std`** in this toolchain (the unstable
  `tcp_keepalive` methods are gone from the pinned `library/std`), so the plan's
  "set_* where ctl verbs exist (ttl, keepalive)" ends at `ttl`.
- x86_64 only: aarch64 is plan 09-14's.

## What differs from the plan

- **A kernel half.**  The plan had none; nettest found two defects in the kernel.
- **`net/mod.rs`: the arms.**  The pinned `std` has no r9 arm to take there: the two arms
  are in `sys/net/connection/mod.rs` and `sys/net/hostname/mod.rs`.
- **The venue** of the leg (decision 6).
- **`keepalive`** (above).

## Found beside the plan

- K1 and K2, and the tooling lessons they cost — each recorded for the next plan: **a
  green gate proves a fix only where the fix's red was shown first.**  An intermediate
  tree's UDP-read half was silently inert — a flag declared inside the locked block
  shadowed the one read outside it — under 24 of 24 hunts and 18 of 18 gates, because the
  hang they model is a TCP read's.  Clippy's diff against `main` named it (two warnings on
  lines the diff had touched); I first misread them as a dead flag, and the compile error
  that followed its removal showed the truth.  Two more: a series script that greps a
  capture counts a stale capture as a pass when the guest cannot boot (it printed 24 of 24
  over the previous run's logs); and a driver that runs on through red legs proves nothing
  after the first.  The scripts now stop at the first red leg, refuse an empty kernel path
  and count a pass only from a fresh capture that holds the banner.
- The std gap of a scoped thread's stack.
- The RED log's misattribution of the `=` (corrected above).
- **S1, S2 and S3** — three defects past the leg's fifteen checks, each with a pin that was
  red first — and what they taught (the section above): a pin passes by orientation; a hang
  read before its deadline; a count against a listing.

## Open

- **Landed (2026-12-05) at the owner's word ("Please land the kernel fix"), not pushed.**  `git rebase
  plan-09-12-devip-lost-wake main` kept the kernel commit's hash and replayed `main`'s
  commits on top; the leg's commit was cherry-picked onto `main`; the landed tip ran the std
  gate there under KVM twice and TCG once from a clean worktree.  A push needs a word of its
  own.
- Not measured: a note posted to a thread blocked in a TCP read (whether `pread` answers
  "interrupted" as the code says); the conversation cap at its limit; a UDP listener read
  through spawned convs.
- **Landed on `main` 2026-12-06 at the owner's word ("land the tcp stress diff")** — the three
  commits on `main` as `a66d846`, `94bcfb3` and `cc5ca4c`, each its branch commit's patch by patch-id, the kernel sources of
  the tip identical to the branch tip's (that of `194987d`, `12440e3`, `8ba6085`), on which the
  stress modes had run; the tip with the std gate's 199 stages under KVM and TCG, 1,604 host tests,
  aarch64's host tests 108/124.  The diff (`09-12-TCP-STRESS-FIXES-DIFF.patch`) stays as the record of
  what was shown; S1, S2 and S3 are `main`'s no longer.
- Not covered by the fixes: a remote peer's lingering socket on a reused local port; a
  socket that reached Closed after its handshake, read as the refusal.
- The owner's: the std gap's disposition; STD-06's allocator half; the aarch64 HVF pass;
  CI's `quick-gate-tcg`, red three times on 2026-12-05 on `f9dbfd3` and green twice
  locally under TCG, its logs behind admin rights.
- Next: plan 09-13 (the suite).
