# Phase 6: Guide Phase 4 - Distributed 9P Extensions and Service Discovery - Context

**Gathered:** 2026-11-29
**Decided:** 2026-11-29 — the owner answered all fifteen questions below
(D-01 to D-15); the plans come next.  D-16 is the owner's word of
2026-12-08, at plan 06-01's landing.  **Aligned:** 2026-12-10 — updated
with the December 2026 RFC (`.planning/rfc-9p2000-aead.md`, `d5ebd728`),
the `docs/` mesh specifications, Phase 9's landed prerequisites, and the
owner's 2026-12-06 ordering (`09-CONTEXT.md` D-21); see the **2026-12-10
Alignment Addendum** at the end of this file.  One decision reaches beyond
this phase: the Rust std for r9 (Phase 9's `libstd_r9`) is built FIRST,
and factotum is its first consumer (D-03).  **Decided again:** 2026-12-31 — the
owner answered eleven questions on the review's open items and four
follow-up design questions (D-17 to D-31); see the **2026-12-31 Addendum**
at the end of this file.

Research: `06-RESEARCH.md` beside this file (five read-only passes over
`main` at `23b863f` plus the records commit).

## Phase Boundary

The roadmap's goal: "Cluster nodes can run atomic compound operations,
stream data with flow control, cache shared files under leases, mount
unions in parallel, interoperate with legacy 9P peers, and find each
other's services dynamically."  Twelve requirements, DIST-01 to DIST-12
(`.planning/REQUIREMENTS.md:84-95`); the exit gate, "Atomic compound
scripts pass; multi-client lease revocation green under 2-CPU SMP; 9front
interop verified".  Depends on Phase 5 — and, since D-03, on Phase 9,
which runs first.

**In, by requirement:** `Tcompound`/`Rcompound` (01); `Tstream`/`Rstream`
with credit and P0–P2 scheduling (02); server `LeaseRecord`s,
`Tlease_revoke`/`Rlease_ack` with the 5 s timeout (03); the three
volatility classes honoured by clients (04); `Treclaim`/`Rreclaim` with
the epoch and the 30 s grace (05); union mounts in `port/src/union.rs` (06);
the legacy gateway, `CHAN_UNTRUSTED_WIRE` and `RFNOLEGACY` (07); the
ring-bypass nodes and `segattach(SG_SHARED, …)` (08); `cmd/beacon` and
`DiscoveryBeaconV2` (09); `cmd/discover` and `/srv/{hostname}_{class}_{instance}`
(10); the 30 s / 330 s lifecycle (11); `#M`'s `healthy_replicas` (12).
By D-03, factotum (USER-05, Phase 12's) is built here as the std's first
consumer.

**Pushed in by earlier records** (no DIST names them): a real
`9P2000.aead` server end (Phase 5 D-28's boundary: the loopback is
gate-only); the authenticated source of `client_id`; a driver for
`Session::poll(now)`; the `StatelessCap` domain secret's provisioning;
`ClientSet`'s cost against a large cohort; the gateway's bounce frames in
the threat model; the geometric chunk spine for slab shards (owner
design — taken for leases by D-14).

**What the research adds that no requirement names** — the work that
makes the rest verifiable: a server-push path in the mount client; a
kernel 9P listener and a TCP-capable `fversion`; multicast receive and UDP
over IPv6 in the stack; a wall clock on x86_64; a two-guest venue; a way
to stage r9-built user programs in an image.

**Out of this phase** (as today): the storage engine that would be the
server behind leases and union layers (Phase 13); more than two CPUs
(Phase 8); zero-copy receive and any cryptographic memory (void since
2026-11-25).  Two things moved by D-03: `libstd_r9` (Phase 9) is the
phase before this one, and factotum (Phase 12) is its first consumer and
this phase's first work.

## What Phase 5's closure left for this phase

- The wire: all ten new opcodes encoded, decoded and pinned; **no
  semantics** (`port/src/chan/msg.rs:145-146`).
- One in-kernel 9P server, boot-gated (`aeadloop=1`), synchronous,
  single-client, without a clock or push — usable as the first host of
  compound and reclaim arms, not of leases or streams.
- A mount client that answers one reply per tag over pipe and ssl fds, and
  a network stack that can send a multicast beacon but not receive one,
  and rejects UDP and TCP over IPv6.
- Built to be reused: `VolatilityClass`, `FidEntry.lease_gen` and
  `.volatility`, the `EXT_QID_VOLATILITY` and `EXT_STREAM_PRIO` records,
  `ClientSet`, the reclaim sweep (`mark_reclaimed`, `sweep_unreclaimed`),
  a `u16` epoch in the table, the handle and the entry; an ordered union
  chain per mount point in `pgrp.rs`; the 52-byte UDP `headers` prefix;
  `/srv` create/post/open/remove; `PageAlloc::take_run` and a kernel heap
  that grows (so a bounded lease or route table is no longer capped by 32
  MiB — though R7 still keeps growing tables on frames).
- Fixed the day this was gathered: the x86_64 network stack's clock ran
  ten times slow (`5246d5a`).

## Decisions (the owner's, 2026-11-29)

Each was put as a question with a recommendation; the owner's answer is
the decision.  Five went against the recommendation and say so: D-01,
D-03, D-06, D-12 and D-14.  The numbers are this phase's own, as Phase 4's
and Phase 5's contexts number theirs; another phase's decision is named
with its phase.

**D-01 — Shape: three waves with an owner stop after each, the network leg
first.**  *(Against the recommendation of semantics first.)*
- *Wave 1, the network:* the loopback grown into a real `#M` (D-08), a
  kernel 9P listener, a TCP-capable `fversion` (`fversion` takes pipe and
  ssl fds only today), the epoch in `Rversion` (D-05), the legacy gateway
  with `RFNOLEGACY` (D-10), interop against plan9port's `9p` through a
  hostfwd rule and, after it, a 9front image (D-04).
- *Wave 2, the semantics:* the server-push path in the mount client first,
  then compound, stream credit, leases with revoke and timeout, reclaim,
  the ring (D-12) and union mounts (D-11), each proved in the loopback and
  the host harness, all of it in CI.
- *Wave 3, discovery:* multicast receive, UDP over IPv6, `beacon` and
  `discover`, the lifecycle — which needs the two-guest venue (D-04) and a
  wall clock (D-13).  The stack's
  own IPv6 leg (multicast receive, UDP and TCP over v6) moved to Phase 9
  the same day (its STD-K04).
- *Before anything else is built on the std:* factotum, pulled forward by
  D-03 — the std's first consumer.

**D-02 — W7: the beacon is 208 bytes.**  Every field of the listing kept,
`_reserved` grown to 13, `#[repr(C, align(8))]`, not packed.  DIST-09 said
"at the size settled by W7"; it says 208 now.  IG-D13 ("not locked;
deferred to Phase 6 (W7)") is settled by this.

**D-03 — N5: factotum is pulled forward, and the std comes first.**
*(Against the recommendation: the seam's secret, the exchange left to
Phase 12.)*  The owner's words: "We really need to pull factotum forward,
but I don't want to start that without having a rust std lib for r9.
Let's make sure the first thing we do, before starting Phase 6 with
factotum pulled forward, is take care of the rust std lib for r9 so that
factotum can be built once against that std lib as its first consumer."
So:
1. Phase 9 (`libstd_r9`, STD-01 to STD-07) runs before this phase.
2. factotum — Track P's, USER-05, Phase 12's — is built in this phase as
   the std's first consumer, once, against that std; Phase 12 inherits
   its completion (the roadmap said so if it were pulled forward).
3. Discovery authenticates through it, as DIST-10 says.  The threat-model
   rows for an authenticated discovery (TM:148, TM:182) stay open until
   that work is planned.  Phase 4's D-16 (the session secret behind a
   seam) stands until factotum supplies the exchange.

**D-04 — The venue.**  The gateway's interop leg against plan9port from the
host through a hostfwd rule for port 564 (CI-able); the two-guest leg on
`-netdev socket`/`hubport` once probed ("Research must confirm" 1), else
the owner's tap bridge as a KVM-only gate; a 9front ISO packaged in nix as
a later, owner's-host leg.

**D-05 — The epoch in `Rversion`.**  The body becomes
`msize[4] version[] epoch[2]`, a deliberate wire change (the pinned
vectors move on purpose); an `Rversion` without the field reads as epoch
0.  DIST-05 carries it.

**D-06 — `NOFID_CURRENT` against the re-key afid: the re-key afid is
renumbered.**  *(Against the recommendation to keep `0xFFFFFFFE` for both
and restrict the RFC value to compound sub-operations.)*  `NOFID_CURRENT`
keeps `0xFFFFFFFE` everywhere the RFC names it.  The re-key exchange's
afid (`transport.rs:70`, `REKEY_AFID`) takes a private value of its own.
It is a change to the Phase 4 wire: its record
(`04-WIRE-DECISIONS.md`), its pinned vectors and the RFC document are
amended by the plan that makes the change, which chooses the value.

**D-07 — DIST-04's wording is amended**: "the volatility classes of the
`EXT_QID_VOLATILITY` record".  No wire change.  The class lives in its own
byte and never in the Qid type byte (Phase 4's D-27, one-way), and a test
pins it.

**D-08 — The server: the loopback grows into a real `#M`**, present on
every boot.  Its listener is the first wave's (D-01); the new semantics
come behind it; the storage server (Phase 13) replaces its backing then.

**D-09 — `cmd/beacon` and `cmd/discover` are Rust on the new std**
(`libstd_r9`, not a separate `r9_libc` as the design listings have it):
factotum is the std's first consumer (D-03), these follow.  The image
manifest learns to stage an r9-built program — Phase 9's STD-01 (`a.out`).

**D-10 — `RFNOLEGACY`**: a `Proc` flag inherited across `rfork` and kept
across `exec`, like `privatemem`; `Chan` gains `untrusted_wire: bool`, set
by the gateway's device at attach and walk and threaded through `dup` and
`op_clone`; `bind`, `mount` and `open` refuse it for a flagged process.

**D-11 — Union mounts: the highest priority that matched; among equals,
the earliest answer.**  The owner's words: "Highest priority that matched,
but where multiple of the same priority (like mounting multiple fossil
instances having the same folder to the same mount-point at the same
priority, all backed by a single venti instance) the earliest answer
should win."  So: commit the highest-priority layer whose filter matched
once it answers (lower probes issued at once, ignored after); where
layers share a priority — several Fossil instances serving one directory
at one mount point, over one Venti — the earliest answer among them wins.
The filters are skip-hints and the walk's result is the truth.  The route
cache and the parallel probes are built now; a layer's published
`entry_hashes` wait for the layer that can publish them (Phase 13).
DIST-06 carries it.

**D-12 — The ring is designed and built in this phase.**  *(Against the
recommendation to defer DIST-08.)*  Its layout and protocol are written
first, then built.  And by this decision `segattach` joins the closed
syscall table: IG-D03 is amended by the owner, 2026-11-29.  DIST-08
carries it.
*Moved forward the same day (Phase 9's D-04):* `segattach`, `segdetach`
and `segfree` are armed in Phase 9 (its STD-K03), whose std first needs
them; the ring's design and build stay here.

**D-13 — A wall clock on x86_64**: read the RTC for an epoch at boot (an
`x86_64/` change), and a boot token that scales the beacon period and the
two thresholds for the gates.
*Moved forward the same day (Phase 9's D-05):* the RTC read and
`#c/bintime` are Phase 9's (its STD-K02); the scaling boot token stays
here.

**D-14 — Lease records: the geometric chunk spine is taken now.**
*(Against "a home-only shard now, the spine later".)*  The owner design
deferred from Phase 5 lands for leases and union routes.  It touches
`framestore`, a floor module, under D-15's waiver with a stop after each
wave; a 64-byte `LeaseRecord` or a 32-byte `UnionRouteEntry` then sits in
a TPHT entry inline, and `ClientSet`'s Roaring variant a pointer.

**D-15 — The `port/src` diff-first rule is waived again for this phase**,
as in Phase 5 (its D-30, D-32): an owner stop after each wave and before
any push, where the owner reviews the cumulative `port/src` diff.

**D-16 — `USER-05` stays unticked until `aarch64`.**  *(The owner,
2026-12-08, at plan 06-01's landing: "Leave `USER-05` unticked until
`aarch64`".)*  The Rust factotum replaces Harvey's on x86_64's four
images by plan 06-01; aarch64's `bootfs` and `swap` images still stage
the C binary, and they take the Rust one once the std reaches aarch64
(Phase 9's plan 09-14).  Until then the requirement carries its
progress note and no tick.  *(2026-12-08, later the same day, on the list of Phase
9's remaining steps: "aarch64 factotum and USER-05 tick should all fold into
09-14" — the owner; Phase 13's `13-CONTEXT.md`, D-07.)*

**Carried, not re-asked:** Phase 4's D-27 (the class in its own byte;
D-07 names it) and its D-16 (behind the seam until D-03's factotum);
IG-D09, IG-D10 (locked); IG-D13 is settled by D-02; IG-D03 is amended by
D-12.

## Specific Ideas (in the decided order)

- **Factotum first, on the std.**  Harvey's C `hfactotum` over `p9sk1` runs
  today in the auth image; the Rust factotum replaces it, built once
  against `libstd_r9` (D-03).  What it needs of the std is the phase
  before's research to establish: the authentication protocol the image
  uses today (`p9sk1`), a factotum's RPC and its `proc` devices.
- **A real `#M`, then its listener, then interop from the host** (D-01,
  D-08, D-04).  plan9port's `9p` dials a hostfwd port; the kernel's
  gateway answers plain `9P2000` and the gate asserts a mount through it.
  `fversion` takes pipe and ssl fds only (`devmnt.rs:1113`): a TCP-capable
  one is the listener's other half.
- **Server push before streams or leases.**  `devmnt`'s reader gains a
  queue for unsolicited messages by type (`Tlease_revoke`, `Rstream`
  updates), with a tag space of its own and a wake through the pipe
  machinery; the lock stays below `DevTop`'s allocations.
- **One clock for the 9P layer.**  A `poll(now)` consumer hung off each
  arch's tick (no allocation from IRQ context), as `devip::stack::tick_check`
  is, with `now` in milliseconds from `timer::millis`/aarch64's ticks.
- **A lease is a record plus a set plus a timer, on the spine.**
  `LeaseRecord` in a TPHT shard keyed by inode, on the geometric chunk
  spine (D-14); `ClientSet` inline up to four; the revoke list is
  `sharers \ {writer}`; the 5 s timeout rides the clock above.
- **Compound and reclaim through the loopback.**  The executor is a small
  interpreter over `op_stream` with a current-fid register and a
  stop-on-first-error count; the `E2eServer` fixture and the loopback's
  `match` take one arm each; the leg is a kernel self-test token on the
  `heapselftest=1` pattern, required by the smp-stress gate (CI, TCG,
  `-smp 2`).  It needs the fid-number map (gap 2) and nothing from the
  network.
- **The ring, written before it is built** (D-12): its layout and
  protocol are a design the first plan that touches it reviews;
  `segattach(SG_SHARED, …)` is its syscall, in the table by the owner's
  decision.
- **Discovery as two Rust programs and one file** (D-09).  `beacon` sends;
  `discover` receives in `headers` mode on two conversations with explicit
  addresses (a wildcard announce lands on one core: `devip/stack.rs:515-523`),
  and tells `#M` of transitions through a ctl file.

## Deferred Ideas

- A layer's published `entry_hashes` (D-11), 9P2000.e and 9P2000.L
  (undefined in every document), the IPv6 site-local group (SITE-01),
  hedged reads.
- A 9front image as a CI leg (the owner's host first: D-04).

## Canonical References

- Phase definition: `.planning/ROADMAP.md` (Phase 6; the settled note of
  2026-11-29), `.planning/REQUIREMENTS.md` (DIST-01 to DIST-12, amended
  2026-11-29; STD-01 to STD-07; USER-05).
- Authoritative: the two v3.0 documents in `docs/` (they outrank
  everything below where they differ).
- The design text: `.planning/intel/constraints.md` (every cited id:
  RFC-P04, P07 to P10; AC-P01 to P05; IG-P03, P04; IG-D09, D10, D13;
  IG-V01), pointing into `.planning/rfc-9p2000-aead.md` (§4.4, §6.2, §7,
  §8, §10 to §12), `.planning/r9-architecture-and-code-v4.md` (§5.5 to
  §5.9, listings 9.8, 9.14, 9.15) and `.planning/r9-implementation-guide-amended-v3.md`
  (§2, §6.3, §6.4, §11).  Superseded: mine for facts, not decisions.
- Policy and audit: `UNSAFE-AUDIT.md`, `.planning/SCALE-AUDIT.md` §10,
  `.planning/PROJECT.md` (the locked decisions, the open notes N5, N10,
  W7), `docs/threat-model.md` (rows 72, 73, 112 to 116, 144 to 148, 179 to
  184).
- What earlier phases decided and pushed forward:
  `.planning/milestones/v3.0-phases/04-guide-phase-2-9p2000-aead-transport-and-fidtable/`
  (`04-CONTEXT.md` D-16, D-27; `04-WIRE-DECISIONS.md`, which D-05 and
  D-06 amend when their plans are written),
  `.planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/`
  (`05-CONTEXT.md` D-28, D-30, D-32; `05-OWNER-STOP-4.md`).

## Research must confirm (before the plans)

1. Whether `-netdev socket` (multicast mode) or `hubport` joins two q35
   guests on one host without root, and whether the NIC then delivers
   multicast frames without `CTRL_VQ` (the netif gate drops them first).
2. Whether slirp forwards a UDP hostfwd (for a host-side discovery peer).
3. The x86_64 RTC: whether QEMU's `mc146818` is readable on this venue
   and what the kernel's boot time base should be (D-13).
4. What plan9port's `9p` needs of a `9P2000` server beyond the base
   messages, and whether the kernel's gateway can answer from a kernel
   tree (it needs a server end: D-08).
5. The cost of `ClientSet`'s per-insert rewrite against a 10,000-reader
   cohort (T-03-21), and how a lease shard and its overflow nodes sit on
   the geometric chunk spine (D-14).
6. How deep a compound script of N operations runs on the client's kernel
   stack through the loopback (32 KiB today).
7. For the phase before this one: what factotum needs of `std` first
   (D-03), and how `std` is built for the r9 target — Phase 9's open
   question.

---

## 2026-12-10 Alignment Addendum (December 2026 RFC & `docs/` Mesh Specs)

Between 2026-11-29 and 2026-12-10, three major things changed:
1. **Phase 9 (`libstd_r9`) and Plan `06-01` landed:** static native ELF64
   execution (`09-18`, `STD-K06`), `segattach`/`segdetach`/`segfree`
   (`09-05`/`09-05b`, `STD-K03`), x86_64 wall clock + `#c/bintime`
   (`09-04`, `STD-K02`) + 1 ms tick (`ac8d41bc`), IPv6 TCP/UDP (`09-06`,
   `STD-K04`), `std::os::r9` + `r9-9p` (`09-19`), `stdsuite` on x86_64 &
   aarch64 (`09-13`, `09-14`), and Rust `factotum` (`06-01`, x86_64
   landed + aarch64 staged in `09-14`; `USER-05` remains unticked until
   aarch64's `p9any-p9sk1-tcp-authsrv` empty-cap check is resolved).
2. **December 2026 RFC & `docs/` Mesh Specifications (`d5ebd728`, `06c7bf83`,
   `72e4ce15`):** `.planning/rfc-9p2000-aead.md` was substantially expanded
   and five companion specifications were added under `docs/`:
   - `docs/factotum-mesh-bringup.md` (11-module architecture, wire/TLV/mux,
     `Noise_IKpsk2`, `devmnt`, `exportfs`, `ds/src/aead_pager.rs`,
     `{x86_64,aarch64}/src/aead_fault.rs`, two-VM `virtio-net` harness, 8
     gate pins)
   - `docs/meshcerts_roaringbitmap_crl_integration.md` (152B Ed25519
     `MeshCert`, `CertFlags`, 144B `SignedCrlHeader` + `revoked.roar`
     Roaring CRL, 296B Msg1 / 112B Msg2, 48B `CapGrant`, 3 gate pins)
   - `docs/domctl_domain_authority_cli_libstd_r9.md` (`sys/src/cmd/domctl`
     CLI on `libstd_r9`, `#![forbid(unsafe_code)]`)
   - `docs/r9-mesh-service-discovery.md` (208B Ed25519-signed
     `MeshBeaconV1` `R9MSH1`, `NodeId`-keyed `/srv` + `/n/dom` hierarchy,
     mesh overlay relaying, multi-path `Unhealthy` probes, 7-test matrix)
   - `docs/r9-mesh-permissions-and-test-plan.md` (mesh permissions,
     64-bit `groups_mask_le`, delegated `AUTHORITY` certs, 12-node test
     plan; Suite 4 Test 4.1 updated 2026-12-10 to hardware MMU isolation
     + `rfork(RFNOLEGACY)` enforcement, with Test 4.2 covering `DIST-16`)
3. **Owner ordering (`09-CONTEXT.md` D-21, 2026-12-06):** `noise_ik` is
   its own plan after `06-01`, and the `BulkPage` sealed-frame demand
   pager is its own plan **last**, after live sessions exist.

### How D-01..D-16 Map Under the Alignment

- **Requirements (`DIST-01`..`DIST-16`):** `REQUIREMENTS.md` and
  `ROADMAP.md` now carry dated alignment notes on `DIST-01`..`DIST-11`
  and add `DIST-13` (multi-lane wire / 2-stage Header+Payload MAC / 36B
  `StatelessCap` / `AFID_REKEY` & `FID_CURRENT`), `DIST-14`
  (`Noise_IKpsk2` + `MeshCert` + `revoked.roar` CRL + `domctl`),
  `DIST-15` (`exportfs` + TCP/mesh `devmnt` + unprivileged two-VM
  `virtio-net` harness), and `DIST-16` (`BulkPage` sealed-frame demand
  pager, last).
- **D-01 (Wave ordering):** Preserves network-first with an owner stop
  after each wave (D-15 waiver), refined to fit D-21:
  - *Wave 1 (Wire, Auth & Network — DIST-13, DIST-14, DIST-15, DIST-07):*
    multi-lane wire + Header MAC + 36B `StatelessCap` + `AFID_REKEY =
    0xFFFF_FFFD`; `Noise_IKpsk2` + `MeshCert` + Roaring CRL (`factotum` +
    `crypto/src/{lane,noise_ik,cert}.rs` + `domctl`); `exportfs`,
    TCP/mesh `devmnt` (with `NOTAG`+`AFID_REKEY` in-band re-key and
    callback tag demux `0x8000..=0xFFFE`), legacy bounce gateway
    (`RFNOLEGACY`, `CLFLUSHOPT` / `DC CIVAC + DSB ISH`), plan9port /
    9front interop, and unprivileged two-VM `virtio-net` UDP socket gate
    (`aead_exportfs_two_vm_virtionet_mount_and_exec`) on both arches.
  - *Wave 2 (Distributed Semantics & Ring — DIST-01..06, DIST-08, DIST-12):*
    prefix-atomic `Tcompound` (`FID_CURRENT = 0xFFFF_FFFE`), bidirectional
    20B-param `Tstream`/`Rstream`, per-client fenced `LeaseRecord` /
    `Tlease_revoke` (on geometric chunk spine, D-14), volatility rules
    (including `Immutable` peer cache fetches & unpadded `Volatile`),
    `Treclaim`/`Rreclaim`, `MNT_MESH_SOFT` partition-isolated parallel
    union mounts (`port/src/union.rs`), `#M` `healthy_replicas` bitmap,
    and `#M` ring-bypass nodes (`segattach(SG_SHARED, …)`).
  - *Wave 3 (Signed Discovery — DIST-09..11):* multicast receive,
    `cmd/beacon` & `cmd/discover` (ELF64 on `libstd_r9`, D-09) speaking
    208B Ed25519-signed `MeshBeaconV1` (`R9MSH1`) over IPv4/IPv6/mesh
    relays, `/srv/{node_hex}_{res_class}_{res_instance}` +
    `/n/dom/{domain}/services/…`, and 30 s / 330 s multi-path lifecycle.
  - *Wave 4 (Last, per 2026-12-06 `09-CONTEXT.md` D-21 — DIST-16):*
    `BulkPage` zero-copy sealed-frame demand pager (`ds/src/aead_pager.rs`
    `#![forbid(unsafe_code)]`, `port/src/pager_bridge.rs`,
    `{x86_64,aarch64}/src/aead_fault.rs`), strictly for wire-ciphertext
    `BulkPage` DMA frames (not the retired software RAM encryption).
- **D-02 (W7 beacon format):** Superseded by 208-byte Ed25519-signed
  `MeshBeaconV1` (`R9MSH1`, 144B TBS + 64B sig; `docs/r9-mesh-service-discovery.md` §2).
  Closes threat-model beacon spoofing (`docs/threat-model.md` line 94).
- **D-03 / D-16 (`factotum`):** `06-01` shipped x86_64 Rust `factotum`;
  `09-14` staged it on aarch64 (`p9any-p9sk1-tcp-authsrv` empty-cap check
  still open before ticking `USER-05`). `Noise_IKpsk2` + `MeshCert` +
  Roaring CRLs extend Rust `factotum` in `DIST-14`.
- **D-04 (Venue):** Two-VM unprivileged venue is now concretely specified
  in `docs/factotum-mesh-bringup.md` §15.B using QEMU
  `-netdev socket,id=mesh0,udp=127.0.0.1:19565,localaddr=127.0.0.1:19564`
  (mirrored across `x86_64` `virtio-net-pci` and `aarch64`
  `virtio-net-device`).
- **D-05 (`Rversion` epoch):** Resolved 2026-12-10 (owner decision):
  `docs/factotum-mesh-bringup.md` §§10–11 now emits `msize[4] version[]
  epoch[2]` in `encode_plain_rversion`, treats an omitted trailing
  `epoch[2]` as epoch `0` on decode, and hashes the full `Rversion`
  frame (including `epoch[2]`) into `Noise_IKpsk2` transcript `H_0`.
- **D-06 (`NOFID_CURRENT` vs re-key afid):** Concrete values are now
  settled by RFC §4.3: `AFID_REKEY = 0xFFFF_FFFD`, `FID_CURRENT =
  0xFFFF_FFFE`, `NOFID = 0xFFFF_FFFF`.
- **D-09 (Userland binaries):** Resolved 2026-12-10 (owner decision):
  `cmd/beacon`, `cmd/discover`, and `cmd/domctl` are all native static
  **ELF64** `#![forbid(unsafe_code)]` binaries built on `libstd_r9`
  (`STD-K06`), and `docs/r9-mesh-service-discovery.md` §§7–8 have been
  rewritten to idiomatic `libstd_r9` Rust matching `domctl` and `factotum`.
- **D-12 / D-13:** `segattach`/`segdetach`/`segfree` (`STD-K03`),
  x86_64 wall clock + `#c/bintime` (`STD-K02`), 1 ms x86_64 tick
  (`ac8d41bc`), and IPv6 TCP/UDP (`STD-K04`) are already landed; only the
  ring design/implementation and lifecycle scale boot token remain here.

### Updated Canonical References

- `.planning/rfc-9p2000-aead.md` (December 2026 revision, `d5ebd728`)
- `docs/factotum-mesh-bringup.md`
- `docs/meshcerts_roaringbitmap_crl_integration.md`
- `docs/domctl_domain_authority_cli_libstd_r9.md`
- `docs/r9-mesh-service-discovery.md`
- `docs/r9-mesh-permissions-and-test-plan.md`
- `docs/plan_r9_architecture_code_compendium_v3_0.md` &
  `docs/r9_implementation_guide_for_agentic_developers_v3_0.md` (native
  ELF64 update, `72e4ce15`)

### Status of "Research must confirm" Items

- **#3 (x86_64 RTC / boot clock):** Resolved in Phase 9 (`09-04`, `STD-K02`)
  + 1 ms tick (`ac8d41bc`).
- **#7 (`std` prerequisites for `factotum`):** Resolved in Phase 9
  (`09-01`..`09-19`) and `06-01` (with aarch64 `p9any-p9sk1-tcp-authsrv`
  empty-cap check remaining).
- **#1 (two-guest venue without root):** Point-to-point UDP socket mesh
  is specified via `-netdev socket,udp=…` (`factotum-mesh-bringup.md`
  §15.B); multicast bus (`-netdev socket,mcast=…` + netif multicast
  receive) remains to verify for Wave 3.
- **#2, #4, #5, #6:** Still open for Wave 1–3 planning.
- **Confirmed before Wave 1 (2026-12-10):** `Rversion` trailing `epoch[2]`
  absorption into `H_0`, `libstd_r9` `cmd/beacon` & `cmd/discover`, and
  Test Suite 4 MMU + `RFNOLEGACY` / `BulkPage` scope are all settled and
  synced in `docs/`. Only upgrading `04-WIRE-DECISIONS.md` and existing
  Phase 4 wire tests (`port/tests/aead_*.rs`) in place to `DIST-13` as
  the first Wave 1 plan remains a Wave 1 planning detail.


## 2026-12-31 Addendum — The Review's Open Items (Owner Decisions D-17 to D-31)

**Asked and answered 2026-12-31**, after the review of `a32aaeb0`
(`docs/rbac-quota-tests/r9-review-a32aaeb0-182953e4.md`) and the landing
of the fixes for its four reproductions and Q1 (`origin/main` `ea148c8a`),
on the owner's word "if there are design decisions to settle, go ahead
and ask me questions to settle those now".  Every question was grounded
in the tree at `ea148c8a` first; the items keep the review's names.
Sizes, formats, identifiers and cadences are left for the plans to
propose against these decisions.

**D-17 — Quota meters and detached sessions are aggregate and durable
(Q4).**  *(The owner, 2026-12-31, choosing "Aggregate and durable" over
"Per node, in memory".)*  A principal's allowance is one allowance across
every serving node of its domain, and a node's restart resumes its meters
and its detached sessions.  What the code does today — one table per
kernel, shared by that kernel's connections and exports
(`quota_enforcer::try_registry_table_for_key`), forgotten at restart —
is the state this replaces, not the design: `docs/mesh/rbac-and-quotas.md`'s
"shared by serving domain" read that way until now.

**D-18 — Serving nodes share the domain's table through leases from a
service.**  A new always-on service holds each domain's meter table (none
exists today: the authority is a certificate and `domctl` is an
operator's tool).  A serving node takes a time-bounded allowance — so
many bytes and operations for so long — spends it locally and returns
what is left.  The data path stays local, and the domain's total is
overshot by at most one lease per node.  *(Chosen over asking the service
on every charge, and over replicas that gossip.)*

**D-19 — A node that cannot reach the service fails closed when its
lease is spent.**  It keeps serving on the allowance it already holds;
once that is used up, data operations are refused until the service
answers again.  Control operations stay exempt, as they are now.  *(Chosen
over falling back to local accounting, and over refusing at once.)*

**D-20 — A restart resumes from the node's own copy and from the
service.**  Both: a local copy for speed and the service as the backup.
Meters are snapshotted periodically and a detached session is written
when it detaches; the few seconds of debt before a crash are lost.

**D-21 — A retried mutating request never applies twice.**  The
operation's id is written to durable storage before it applies and its
reply after, so a retried id gets the stored answer.  One small durable
write per mutating request.  *(Chosen over accepting that a retry after a
restart may apply twice.)*

**D-22 — An anonymous connection takes the next of the 32 fairness
children (Q5).**  Peers with one connection each get their own share; the
anonymous parent still bounds the total, so a peer that opens many
connections does no better than today.  The export charges child 0 for
every anonymous request now; the export session does not know its peer's
network address, which fairness per host (not chosen) would have needed.

**D-23 — A compound is admitted as a whole script before any side effect
(Q3).**  Every operation is charged first; if the quota cannot carry the
script now, the whole compound is held until it can, under the same
one-second bound as other requests (`MAX_SERVER_PACE_NS`, `96683d9c`),
and refused whole with a quota status if it never can.  No half-applied
compound, and a client can tell throttling from an I/O error: today a
throttled operation fails the compound with status 5 after an earlier
write has applied.  *(Chosen over a quota status alone, and over leaving
status 5.)*  The status's number is the protocol doc's to fix.

**D-24 — Mutating requests carry an operation id (P1).**  An optional
extension: the exporter keeps each operation's reply with the session, and
a retry with the same id gets the stored answer.  It lives as long as the
session — 300 s when detached — and, by D-21 and D-20, in the journal and
the durable copies.  The extension's identifier is the next free one in
`docs/protocols/9p2000-aead.md`'s table (10 is `EXT_RESUME_SELECTOR`).

**D-25 — The kernel enforces congestion shaping as the profile flags say
(Q2).**  It computes the scales from its own link telemetry and admits by
them: four QoS classes, elastic borrow, and an anonymous bulk stream
deferred under heavy congestion, as the default anonymous profile's
`DENY_BULK_ON_CONGESTION` already states.  Today `set_quota_scales` has no
caller and only meshviz computes what the scales would be.  *(Chosen over
scaling without the deny, and over removing the seam.)*

**D-26 — Fids follow a migrating process to another node, through the
domain service (G1).**  The destination node adopts the session through
the service of D-18: the two-phase `Treclaim(LIVE_SWAP)` algorithm
(`port::reclaim_batch`, host-tested) is wired into the live path and
offered on certified exports.  *(Chosen over the roadmap, and over the
same server first.)*

**D-27 — Certified mounts offer multipath for `BulkPage` (G2).**  The
certified server advertises `FEAT_MULTIPATH`: `BulkPage` frames take
healthy routes round-robin and fail over, and metadata and control stay
single-path, as the protocol doc describes the feature.  Today the
certified server advertises fenced writes alone.  *(Chosen over the
roadmap.)*

**D-28 — An interrupted mutation is reconciled with its backend.**  When
recovery finds a durable operation intent but no stored reply, the server
asks the backend whether that exact operation committed.  It stores and
returns the established answer, or establishes that no effect occurred
before allowing a fresh attempt; it never guesses and never blindly
reapplies.  *(Chosen over returning outcome-unknown until an external
actor intervenes, and over automatic reapplication.)*  The reconciliation
contract is part of the backend interface, not a collection of per-op
guesses in the export dispatcher.

**D-29 — Every AEAD mutation carries an operation id.**  The requirement
is not confined to certified exports: any `9P2000.aead` request that can
mutate backend data or metadata carries `EXT_OPERATION_ID`.  Read-only
and control traffic need not carry it.  A compound names its whole script
with one id on the outer frame.  *(Chosen against limiting the requirement
to certified mutations.)*

**D-30 — A domain allowance includes stateful FID slots.**  Bytes,
operations and time alone would leave `max_stateful_fids` bypassable by
moving to another serving node.  Each lease therefore carries a bounded
FID grant too, and its return or expiry releases the unused slots.

**D-31 — The domain-state service is replicated by consensus.**  It is
not one authoritative process with backups.  A replicated log commits
allowance leases, meter snapshots, detached sessions and migration
handoffs through a quorum; every replica keeps durable local state.
Ordinary mutation intents and replies commit locally first and replicate
in batches, so D-18's local data path gains no consensus round trip;
cross-node adoption waits for the operation journal's required replicated
high-water mark.  A serving node without a current quorum-backed lease
follows D-19.  *(Chosen against a single durable authority.)*  Membership,
election, log and snapshot formats, and the exact service API are plan
contracts; no existing FROST operator-signing ceremony is to be mistaken
for a running consensus protocol.

**Settled by the code or the protocol, so not asked:**

- **Q6:** the registry's shared meter table is the only one;
  `set_rbac_policy` stops installing a private table.
- **P2:** the server keeps its stream cursor and returns it; the client
  resumes from there.
- **P4:** `plain_reclaim` refuses an epoch other than the current one, as
  `docs/protocols/9p2000-aead.md` §13.1 already requires.
- **G3:** the 300 s and 32 of a listener's detached sessions stay — the
  protocol doc fixes both (§13, "Detached lifetime and cleanup").

**Corrected in the review's text by the grounding:**

- **G3** said rebind has no automatic caller.  `discover` has written
  `rebind <mount> <fd>` on every roam since `7f8bbb15` (2026-12-13), and
  the discovery gate exercises it.  What stands is its subject: the same
  server only.
- **Q4** read "shared by serving domain" as a promise across nodes.  The
  doc's registry is one kernel's.  D-17 now makes the promise real.
- **G1** on x86_64 (which the review had not checked): the live migration
  path does not call the file server's reclaim engine there either.
- **Q3** since `0c106182`: a lease refusal in a compound answers 13; only
  a quota refusal still answers 5.

**Execution plan:** `06-D17-D27-PLAN.md` turns D-17 through D-31 into the
approved `06-16` through `06-24` dependency-ordered work packages.  The
individual `06-XX-PLAN.md` files carry the implementation detail; execution
still follows their owner-review gates.
