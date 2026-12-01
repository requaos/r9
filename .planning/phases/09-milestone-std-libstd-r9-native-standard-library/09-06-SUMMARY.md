# Plan 09-06 — IPv6 for TCP and UDP: summary

**Status (2026-12-01): EXECUTED and committed on `main`, not pushed —
three commits after `8ea2e41` (`25c4adc` the stack, `df227e8` the failed
connect, `ae1bb97` the leg).  The boot gates were SKIPPED at the owner's
word ("skip running the gates because we have an important plan to
implement now"); the host legs ran green on `main`.  The leg ran green
once on each architecture on the plan's kernel before that word — and
that kernel differs from `main`'s by the failed-connect fix alone.**

## What was built

- **The address bridge** (`port/src/devip/proto.rs`): three helpers make
  the devip 16-byte form and smoltcp's address one vocabulary — `ip_of`
  (a v4-mapped address is v4, anything else v6), `ip16` (v4 under the
  v4prefix, v6 as it is), `local_of` (none for IPnoaddr and the
  unspecified).  Every v4-only site of TCP and UDP takes them: the tcp
  connect, the listen pop (`devip.rs`), udp's socket bind, write,
  receive drain, and the 52-byte headers-mode prefix.
- **The dial text**: `connect` and `announce` accept the bracketed
  `[v6]!port` beside the kernel's unbracketed one; the kernel prints
  `devip: <proto> connect [<addr>]: the bracketed dial text` for the
  bracketed form alone.
- **findlocalip's loopback class in the remote's family**
  (`port/src/devip/ipifc.rs`) — a second defect the leg found (below).
- **The failed connect** (`df227e8`, the owner's "don't inherit the bug
  from the donor"): a connect the protocol refuses before any handshake
  — a remote port 0, a local port taken, no bound medium — left the
  conv `Connecting` (the donor's `connectctlmsg` does the same), so a
  retry was "connection in use" and nothing on the conv said why.  The
  conv goes back to Idle now.  A connect the tcp bridge sees fail —
  refused, timed out — keeps the donor's other shape (Connected with the
  reason hung on it), which `tcp_connect_fail` has written by then.
- **The leg** (`ae1bb97`): typed rc in both net gates — `add ::1 /128`
  on the loopback; tcpecho over `::1` by both dial forms (the kernel's
  line required); udpecho (headers mode) over `::1`; `announce [::1]!6001`.

## The venue (the plan's first task), measured

On `main`'s kernel before the plan, in the net image under KVM: the
loopback medium takes `echo add ::1 /128 > /net/ipifc/$c/ctl` as it was —
the status file, the self table and the route table carry `::1` — and
`ip/ping -6 ::1` answers.  No slirp prefix is needed for a leg inside
the guest; the ether (slirp IPv6, NDP, autoconf) stays Phase 6's venue
(D-05: "Phase 6 keeps discovery and its venue").  smoltcp was built with
`proto-ipv6` and the ether device already carried IPv6 frames; the
conv's files already printed v6.  The work was narrower than the
research implied.

## The RED, kept (`09-06-RED.log`)

- In the guest: TCP `connect ::1!7` → `bad ip address syntax`; the
  bracketed `[::1]!7` → the same; UDP `connect ::1!port` succeeded, the
  write → `bad ip address syntax`.
- The leg on the same kernel: `echo: write error: bad ip address syntax`
  at the first connect, `netip: FAIL`.
- The seven pins on the old code: each with the error it pins.

## Verification

- Host: port 277 tests (seven new); `main` — check, the four clippy legs
  at their counts (ds 2, port 43, x86_64 17/32/55, aarch64 51), 1,466
  tests.
- In the guest with the plan's kernel: the probe driver showed tcpecho
  answering over `::1` for both dial forms, udpecho answering a v6
  datagram, the announce naming `::1`.
- The leg: x86_64's net gate under KVM (19 s) and aarch64's under TCG
  (87 s), once each — on the plan's kernel, before the failed-connect
  fix.  Not run on `main`'s final kernel, at the owner's word; CI runs
  both gates on the push.
- UNSAFE-AUDIT: no change — `port/` is `#![forbid(unsafe_code)]`.

## Findings

1. **`find_local_ip` handed a v6 loopback remote a v4 local.**  The
   loopback class took the first loopback-class local of either family,
   so with 127.0.0.1 added before `::1` — the gate fixture's order — a
   v6 connect bound 127.0.0.1, its SYN never left, and it timed out.  My
   first probe passed only because it added `::1` first; the gate's own
   flow found it.  Fixed with a family check, pinned in both orders'
   terms (the fixture's).
2. **UDP's connect already accepted v6; only the write was refused.**
3. **A failed connect left the conv `Connecting`** — the donor's own
   (`devip.c`'s `connectctlmsg`); fixed at the owner's word.  The
   bridge's failures (refused, timed out) keep the donor's hung-up shape,
   which the existing pins hold as a contract (§3).
4. **`ip/ping -6 ::1` prints "bad type/code/sequence 128/0/… (want
   129/0/…)" per reply while succeeding** — icmpv6's loopback path;
   not this plan's, noted.
5. **`add6` needs the ether's MAC (EUI-64) and refuses link-local
   prefixes** — as the donor; `add` is the verb for a whole v6 address.
   Left, recorded.
6. Driver slips: Tcl expands `$var` and runs `[…]` inside `send "…"`;
   rc's continuation prompt is a bare tab; a typed marker's own echo
   matches first.
7. A host pin that binds the medium must tear it down (remove, unbind,
   close the conv) or 21 later pins cascade on "already bound".

## Open

- A push of the three commits needs its word (CI runs both net gates).
- The ether venue for v6 (slirp prefix, NDP, `ra6`) and multicast
  receive: Phase 6's.
