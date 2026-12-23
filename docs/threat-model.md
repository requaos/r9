# r9 Threat Model

This document states what r9's `9P2000.aead` transport and its process isolation are meant to
protect, against whom, and what is deliberately left unprotected.  It gathers the security
statements scattered through the design documents into one place, so that the phases that
build the protections can be checked against a single statement of intent.

**Status.** This is a living document.  Nothing in it is fixed, the scope boundary included; later
phases revise it as designs firm up.  Except where a row says otherwise, no protection described in
this document is implemented in r9's code.  At the time of writing the workspace members are
`aarch64`, `crypto`, `ds`, `port`, `riscv64`, `x86_64` and `xtask`: the six Phase 4 wire protections
of section 5 are implemented and host-tested but used by no booted kernel (Phase 4 D-23), and every
other protection below is a design intention with a delivering phase, given the status
`not implemented` in section 5.  Read "is specified to" wherever a mechanism is described.

**Citation rule.** Every statement cites the document that makes it, or is marked as new.  The tags
are `[AC n]` for a section of the v3.0 architecture compendium, `[RFC n.n]` for a section of the
`9P2000.aead` RFC, `[IG n]` for a section of the v3.0 implementation guide, and `[PT §n.n]` or
`[PT Test n.n]` for a section or a numbered test of the permissions and test plan.  For the
2026-12-23 resilience program, `[SPEC §n.n]` cites `docs/9p2000-aead-improvements-spec.md` and
`[PLAN Pn]` cites `docs/9p2000-aead-improvements-implementation-plan.md`.  The mark
**[new]** means the statement is made first in this document and has no source; those are the
statements a reviewer most needs to check.  A row that carries both a tag and **[new]** has a
sourced part and an unsourced part, and says which is which.  The documents are listed under
Sources; where the superseded v2.1/v4 documents disagree with the v3.0 documents, the v3.0
documents win.

---

## 1. Scope boundary

The memory protection boundary is hardware MMU isolation, quoted word for word from the v3.0
compendium's rescope summary [AC 1]:

> Uniform hardware MMU isolation (`CR3`/`TTBR0`/`satp` + PTE `RO`/`RW`) across `x86_64`, `aarch64`, and `riscv64`.

Per-process page tables, read-only user text and kernel/user separation are the whole of the memory
boundary; there is no software key separation between processes **[new]**.

**In scope:** prevention of packet splicing, injection, and replay over 9P network connections
(`9P2000.aead` transit security) [AC 1] [AC 5]; isolation between processes by the hardware MMU
[AC 1]; confinement of cleartext legacy links at the translation gateway, with
`rfork(RFNOLEGACY)` as the process opt-out [AC 5] [RFC 10.3].

**Removed from scope by the 2026-11-25 v3.0 rescope** [AC 1]: software protection of pages at rest
(evicted frames, backing stores, NVMe swap, Venti archives); stale-frame and shadow-frame
encryption; `ymm0`-`ymm5` register sealing; `PKEY`/`WRPKRU` page-fault hooks; and sibling-key
isolation.  The compendium's mandate table marks the v2.1 software RAM encryption baseline
"**Dropped.**" in favour of the hardware MMU boundary quoted above [AC 1].

**Out of scope:** physical hardware bus probing of live DRAM, cold-boot physical attacks, and
arbitrary code execution within the kernel context.  Hardware memory encryption (AMD SEV-SNP,
Intel TDX) is the remedy if physical DRAM bus sniffing is ever brought into the threat model.
(Carried from the superseded v4 compendium's section 2.2; the v3.0 rescope changed none of it.)
**[new]**

---

## 2. Assets

What an attacker would want to read, forge or destroy.  The sources name these things but never
list them as assets; the list as a list is **[new]**.

| Asset | Where it lives | Source |
|-------|----------------|--------|
| A process's private memory (heap, stack, data) | The process's own address space, isolated by the hardware MMU | [AC 1] |
| The session secret produced by the authenticated key exchange | The `factotum` agent at each end of a connection | [RFC 3.2] |
| The per-connection, per-direction channel keys (cipher key, MAC key, nonce prefix) | Each endpoint's memory tables, until the channel is closed and they are zeroized | [RFC 3.2] |
| The cluster (domain) secret that signs `StatelessCap` tokens | Every server replica in the cluster | [AC 1] [RFC 5.2] |
| 9P message payloads in transit | Ciphertext on the network between two nodes | [RFC 3] [AC 5] |
| 9P control headers (size, type, tag, `FidHandle`, sequence nonce, `ExtMask`, extension TLVs) | Cleartext on the wire; authenticated by the packet MAC, not hidden | [RFC 4.2] [RFC 4.3] [AC 5] |
| Capability tokens carried as `EXT_CAP_TOKEN` (32 bytes) and the revocation list they are checked against | The wire, and the server's cache-resident revocation list | [RFC 4.4] |
| `StatelessCap` tokens | Held by the client as its file handle | [AC 1] [RFC 5.2] |
| The legacy session key `K_legacy_session` and the plaintext that passes through the legacy gateway | Pre-pinned, non-pageable kernel bounce frames | [AC 5] [RFC 10.2] |
| Discovered service records `/srv/{hostname}_{class}_{instance}`, their `.status` files and the `healthy_replicas` set | `/srv` and the `#M` mount driver | [new] (was [AC 5.9] of the superseded v4 compendium) |
| User and group records (`/adm/users`) | The file server `fossil01` | [PT §3.2] |
| The server's ability to complete a write while clients hold read leases | The lease state on the server | [RFC 11] |

---

## 3. Attacker classes and capabilities

The sources name only "network adversaries" `[RFC 4.3]`, "malicious processes" and "malicious or
unresponsive clients" `[RFC 11]`, and the test persona `eve` `[PT §3.1]`.  They do not define
attacker classes or state capabilities.  The classification below, and every capability not quoted
from a source, is **[new]**.

| Class | Capabilities | In or out of scope | Source |
|-------|--------------|--------------------|--------|
| On-path network adversary | Reads every packet on a fabric between nodes; replays a captured packet; moves a valid payload to another channel by editing the cleartext header; injects packets.  Also drops, delays and reorders packets **[new]** | In scope: splicing, injection and replay | [RFC 4.3] [PT Test 2.3] [AC 5] |
| Malicious local process, including a sibling running under the same user | Runs arbitrary user-mode code; tries to read another process's private memory; aims its stack pointer outside its stack before a note is delivered; writes crafted bytes to a device file | In scope: the hardware MMU is the memory boundary.  The note and device cases are corrected defects, not boundary items **[new]** | [PT §3.1] [AC 1] [IG 2] |
| Authenticated user without permission for a file | Mounts the file server with valid credentials and tries to read or change files that belong to others | Covered by the permission suites; not named in the boundary **[new]** | [PT §3.1] [PT Test 1.1] |
| User from another authentication domain with no local record | Presents a valid ticket for the other domain and tries to read private files | Covered by the permission suites; not named in the boundary **[new]** | [PT Test 3.2] |
| Malicious or unresponsive client holding leases | Keeps read leases and withholds `Rlease_ack`, to stall a conflicting write | In scope of the RFC's security considerations; not named in the boundary **[new]** | [RFC 11] [RFC 6.2.3] |
| Cleartext legacy peer, and anyone on the path to it | Speaks `9P2000`, `9P2000.u`, `9P2000.e` or `9P2000.L` with no encryption; sees and can alter everything on that link (the path part is **[new]**) | Data on a legacy link is unprotected by design; the gateway and `RFNOLEGACY` limit what reaches it | [AC 5] [RFC 10.1] [RFC 10.3] |
| Sender of forged discovery beacons | Any host that can send to the discovery multicast groups emits a beacon with a hostname, class, address and port of its choosing, or replays one | Refused before any dial: `MeshBeaconV1` is a fixed 208-byte frame whose 144-byte body carries an Ed25519 signature, a domain hash, a `cert_serial` checked against the Roaring CRL and a per-node anti-replay nonce; `discover` acts only after `factotum`'s `mesh_beacon_verify` answers `ok`, and an unauthenticated endpoint change never moves a peer.  A relay cannot alter the signed body, so its hop accounting lives in the outer route shim. **[new]** | [new] (the beacon format was [AC 5.9] of the superseded v4 compendium) |
| Compromised replica, or any other holder of the cluster secret | Mints a `StatelessCap` for any immutable file and has it accepted by every replica | No source treats it **[new]** | [RFC 5.2] |
| Compromised `factotum` or authentication server | Learns or chooses the session secret from which channel keys are derived | No source treats it **[new]** | [RFC 3.2] |
| Physical attacker with bus or cold-boot access | Probes live DRAM on the memory bus; images memory after a cold boot | Out of scope | [new] (carried from [AC 2.2] of the superseded v4 compendium) |
| Attacker executing code in kernel context | Reads keys directly, because keys are held in kernel memory | Out of scope | [new] (carried from [AC 2.2] of the superseded v4 compendium) |

---

## 4. Trust boundaries

Where data or control passes between parties that do not trust each other equally.  No source has
a trust-boundary list; the list as a list is **[new]**.

| Boundary | What crosses it | Source |
|----------|-----------------|--------|
| User process and kernel | System calls from a closed list; the user stack pointer at note delivery; bytes written to device files; user buffers the kernel reads and writes | [AC 1] [IG 2] |
| Process and process | Nothing is meant to cross: each process has its own page tables, and read-only user text is shared only as read-only mappings | [AC 1] |
| Node and network | Authenticated ciphertext with cleartext headers; incoming frames are verified and decrypted on receipt into standard kernel frames, with no fault-time decryption | [RFC 4.3] [AC 5] |
| Application and network adapter through the user-space ring | Ring nodes under `#M` mapped into user space with `segattach`'s five-argument form (`attr, class, va, len, fd`; an anonymous class refuses any descriptor but -1), bypassing the kernel file layer | [AC 5] |
| Authentication domain and authentication domain | Tickets from one domain presented to a server in another; an unregistered user is attenuated to `none` | [PT Test 3.1] [PT Test 3.2] |
| Native transport and the legacy gateway | Plaintext exists in kernel bounce frames while it is translated to or from an unencrypted peer | [AC 5] [RFC 10.2] |
| The cluster and the discovery multicast groups | Signed `MeshBeaconV1` frames arrive from the local subnet, link or site scope; a frame is verified (magic/length, domain hash, CRL serial, Ed25519 signature, nonce) before it can cause a dial or a `/srv` entry | [new] (was [AC 5.9] [IG 6.4] of the superseded v2.1/v4 documents) |
| Kernel and `factotum` | `factotum` runs the authenticated key exchange that yields the session secret; every channel key is derived from that secret | [RFC 3.2] |
| Processes sharing one pooled connection | Several processes and users on one node send over a single connection, told apart by capability tokens | [RFC 4.4] |
| Server replica and server replica | Replicas share the domain secret, so each accepts tokens the others issued | [RFC 5.2] |
| Portable kernel code and architecture code | Hardware operations (inline assembly, raw atomics, MMIO) are confined to the architecture crates behind audited comments and reached through safe interfaces | [AC 2] |
| Network fabrics | Storage traffic, grid traffic and terminal traffic are carried on separate VLANs in the test topology | [PT §2.2] |

---

## 5. Protections

Each row is a protection a source specifies, the attacker class from section 3 it addresses, and
the phase of `.planning/ROADMAP.md` that is planned to deliver it.  The phase column and the pairing
of protection with attacker are **[new]**; the sources give neither.  The rows are worded in the
present tense for brevity; each describes what a source specifies, not something r9 does.  Every
status is `not implemented` except the six Phase 4 wire protections, which are implemented and
host-tested but not yet used by a booted kernel.

| Protection, as specified | Attacker addressed | Source | Delivering phase | Status |
|------------|--------------------|--------|------------------|--------|
| Processes are isolated by hardware MMU per-process page tables (`CR3`/`TTBR0`/`satp`), and user text is mapped read-only so the evictor can drop unmodified file-backed pages | Malicious local process | [AC 1] | Phase 5 (read-only user text and dirty tracking; per-process page tables pre-exist) | not implemented |
| Frames pinned while the kernel holds user memory across a sleep are never chosen by the evictor, so they are not reused mid-operation | None; a kernel defect | **[new]** (Phase 5 D-17, D-21) | Phase 5 | not implemented |
| 9P payloads in transit are encrypted with ChaCha20 | On-path network adversary | [RFC 3.1] [AC 5] | Phase 4 | implemented and host-tested in Phase 4; not used by a booted kernel (D-23) |
| Splicing, injection and replay are rejected: size, type, tag, `FidHandle`, sequence nonce, `ExtMask` and TLVs are authenticated, and the receiver accepts only the next sequence number | On-path network adversary | [RFC 4.2] [RFC 4.3] [AC 5] [PT Test 2.3] | Phase 4 | implemented and host-tested in Phase 4; not used by a booted kernel (D-23) |
| On a MAC failure the receiver ends the connection and zeroes the channel state without processing any enclosed byte | On-path network adversary | [RFC 4.3] [RFC 11] | Phase 4 | implemented and host-tested in Phase 4; not used by a booted kernel (D-23) |
| Channel keys are dropped and zeroized when a channel is closed, so captured packets stay unreadable | Attacker who records traffic and later obtains endpoint state | [RFC 3.2] | Phase 4 | implemented and host-tested in Phase 4; not used by a booted kernel (D-23) |
| A channel re-keys before its sequence counter reaches 2^64 - 1, so a nonce is never reused under one key | On-path network adversary | [RFC 11] | Phase 4 | implemented and host-tested in Phase 4; not used by a booted kernel (D-23) |
| A `StatelessCap` is accepted only if its MAC verifies under the cluster secret | Client that forges or alters a file handle | [AC 1] [RFC 5.2] | Phase 4 | implemented and host-tested in Phase 4; not used by a booted kernel (D-23) |
| A capability token on a pooled connection is validated against a revocation list | Process on a shared connection using a revoked or forged token | [RFC 4.4] | Phase 4 | not implemented |
| After failover, a reclaimed handle is restored only when the client's capability token validates; unreclaimed handles are freed and their keys zeroized | Client replaying a stale handle | [RFC 6.2.4] [RFC 5.2] | Phase 4 and Phase 6 | not implemented |
| Legacy traffic exists as plaintext only in pre-pinned, non-pageable bounce frames that are zeroized and cache-cleaned (`CLFLUSHOPT`/`CLFLUSH` on x86_64, `DC CIVAC + DSB ISH` on aarch64) after each use (N10) | Cleartext legacy peer; local process hoping to find leftovers | [AC 5] [RFC 9.2] [RFC 10.2] | Phase 6 | implemented and host-tested in Phase 6; not used by a booted kernel |
| A process that calls `rfork(RFNOLEGACY)` (bit 18) cannot mount, bind, walk, open, create in or inherit a legacy channel; the refusal is `Eperm` (`permission denied: RFNOLEGACY`).  A legacy channel is one through the legacy gateway, or under a mount whose transport is a `#D` ssl session or a network conversation (`#I`) that did not complete 9P2000.aead; a `#|` pipe to a local server is not legacy.  `factotum` runs under it alongside `private` and `noswap` | Cleartext legacy peer (accidental leakage to it) | [RFC 10.3] [AC 5] [RFC 10.2] | Phase 6 | implemented and host-tested in Phase 6; the marking and refusals run in a booted kernel, the legacy gateway does not |
| A client that does not acknowledge a lease revocation within the timeout (default 5 seconds) loses the lease and its channel | Malicious or unresponsive client holding leases | [RFC 11] [RFC 6.2.3] | Phase 6 | not implemented |
| A discovered resource is authenticated before its channel is registered in `/srv` | Sender of forged discovery beacons | [new] (was [AC 5.9] of the superseded v4 compendium) | Phase 6 | implemented and host-tested in Phase 6; not used by a booted kernel |
| A note is delivered only onto a real stack segment, with checked arithmetic inside the stack bounds | Malicious local process aiming its stack pointer | [AC 1] [IG 2] | Phase 7 | not implemented |
| The kernel builds every VirtIO header for the `#G` device itself; user bytes never become a kernel header (the device is [AC 7]; the header rule is **[new]**) | Malicious local process writing crafted bytes | [AC 7] [new] | Phase 14 | not implemented |
| File access follows owner and group permissions, only a group leader can change a group's membership, and a user with no local record is attenuated to `none` | Authenticated user without permission; user from another domain | [PT Test 1.1] [PT Test 1.3] [PT Test 3.2] | Phase 13 | not implemented |

The two Phase 6 legacy rows are host-tested by `cargo xtask test` and `cargo xtask test-9p`
(`port/tests/legacy_9p_test.rs`, `port/tests/devmnt_test.rs` and the arch `rfork` mask pins).
The `RFNOLEGACY` row's marking (`sys_mount` through `legacy_9p::mount_gate`, carried by every
devmnt walk, clone, open and create) and its refusals are in the booted kernel; the legacy
gateway itself is not reached by a live cleartext peer until the two-VM harness lands, and the
x86_64 interop gate is a CI/Linux-host task.  A userland process that pumps a cleartext
network conversation into a `#|` pipe is outside what the kernel can see.
The N10 boundary is therefore: cleartext exists only inside the gateway's two pre-allocated
kernel bounce frames, and each frame is zeroized and cache-cleaned on release before the next
frame may use it.

The six Phase 4 wire protections above are host-tested by `cargo xtask test-9p` over an in-memory
link and are not used by a booted kernel: `devmnt` still offers plain `9P2000` by default (D-23).
Peer authentication is not provided in Phase 4 (D-16): the session secret is supplied behind a test
seam, the real authenticated exchange is undecided, and no live authenticated connection between
two real machines comes out of this phase.  The capability-revocation and failover-reclaim rows
remain unimplemented.

---

## 6. Out of scope and the remedy

- Probing live DRAM on the physical memory bus is out of scope.  **[new]** (carried from [AC 2.2] of the superseded v4 compendium)
- Cold-boot attacks on physical memory are out of scope.  **[new]** (carried from [AC 2.2] of the superseded v4 compendium)
- Arbitrary code execution in kernel context is out of scope: cryptographic keys are held in kernel memory, so a compromised kernel supervisor exposes them.  **[new]** (carried from [AC 2.2] of the superseded v4 compendium)
- Software protection of pages at rest, stale-frame and shadow-frame encryption, `ymm0`-`ymm5` register sealing, `PKEY`/`WRPKRU` page-fault hooks and sibling-key isolation are removed from scope by the 2026-11-25 v3.0 rescope, which drops software cryptographic memory in favour of hardware MMU isolation.  [AC 1]
- The remedy for physical DRAM threats is hardware memory encryption, AMD SEV-SNP or Intel TDX, required if bus sniffing is ever brought into the threat model.  **[new]** (carried from [AC 2.2] of the superseded v4 compendium)
- It follows that none of the protections in section 5 is a defence against an attacker in any of these positions, and none should be described as one.  **[new]**

---

## 7. Open points and source contradictions

The rescope settled or voided most of the points this section used to track.  The dispositions,
none of which this document settles by itself:

- **Settled or void since 2026-11-25.**  The MAC primitive is keyed BLAKE3 only (W3, Phase 3); session keys are per connection and per direction (W4, Phase 4 D-15); ChaCha20 uses the RFC 8439 layout (N1, Phase 3 D-06); the `StatelessCap` travels in its own TLV under a sixth `ExtMask` bit (W2, Phase 4 D-11 to D-14); the wire MAC is verified on packet receipt before any field is acted on, and the fault-time check is void because frames are verified and decrypted on receive (N11, Phase 4 D-26); the stale-frame mechanism, the shadow-frame boundary sentence and `RFRANDMEM`'s semantics are void with software cryptographic memory (N8 to N10).  [RFC 3.1] [RFC 3.2] [RFC 4.4]
- **The legacy bounce-frame boundary (N10).**  Settled 2026-12-10 by Phase 6 `DIST-07` [AC 5] [RFC 9.2] [RFC 10.2]: the
  gateway's cleartext plaintext lives only in pre-pinned, non-pageable kernel bounce frames,
  which are zeroized and cache-cleaned (`CLFLUSHOPT`/`CLFLUSH` on x86_64, `DC CIVAC + DSB ISH`
  on aarch64) after every ingress and egress; `rfork(RFNOLEGACY)` keeps a flagged process from
  walking, opening, binding, mounting or inheriting such a channel.  [AC 5] [RFC 9.2] [RFC 10.2]
- **The retired `rfork` cryptographic bits.**  rfork bits 18-20 were retired with software cryptographic memory by the 2026-11-25 v3.0 rescope (CORR-04, D-02): `RFNOLEGACY` is bit 18 (`1 << 18`), and the adjacent bits 19-21 are free.  The compendium's eliminated list names the retired flags.  [AC 1] **[new]**
- **`StatelessCap` contents and tag length.**  The wire form is settled (W2, Phase 4); the remaining gap is that no source gives the forgery bound the 8-byte capability tag is meant to provide or a limit on verification attempts.  [RFC 5.2] **[new]**
- **Beacon spoofing.**  The discovery beacon has no authentication field, and no source says what a forged or replayed beacon can cause before the authentication step that precedes `/srv` registration: dialling an attacker's address, exhausting connections, or holding a dead node `Healthy`.  **[new]**
- **How discovery authenticates.**  No source says which identity a beacon's `hostname` and `domain` fields are checked against.  **[new]**
- **Denial of service other than lease retention.**  Lease retention is the only availability attack any source treats `[RFC 11]`.  Connection floods, forced teardown by a single forged packet (the response to a MAC failure is to end the connection `[RFC 4.3]`), and resource exhaustion are untreated.  **[new]**
- **Trust placed in `factotum`.**  Every channel key descends from a secret `factotum` produces `[RFC 3.2]`.  No source states what is assumed about `factotum`, the authentication server, or the key-exchange protocol, which the RFC gives only by example (a Noise handshake or a DP9IK ticket exchange); Phase 4 injects the session secret behind a test seam (D-16).  **[new]**
- **Trust placed in holders of the cluster secret.**  Any replica holding the domain secret can issue a token every other replica accepts `[RFC 5.2]`.  No source covers the compromise of one replica, rotation of the secret, or revocation of a `StatelessCap`.  **[new]**
- **Side channels.**  Timing of MAC verification, cache occupancy, speculative-execution channels and the access pattern visible in cleartext headers are untreated by every source.  **[new]**
- **Traffic analysis.**  Headers are authenticated but sent in the clear `[RFC 4.3]`, so message types, sizes, handles and timing are visible to an on-path observer.  No source says whether that is accepted.  **[new]**

---

## 8. P0 resilience foundations (2026-12-23)

**Status.** P0 lands common protocol foundations only.  Feature bits remain zero and disabled
(`IMPLEMENTED_FEATURES = 0`); each feature bit is enabled only when its landing phase is present and
gated: `FEAT_DATAGRAM_WINDOW` and `FEAT_SACK_NACK` in P1, `FEAT_MULTIPATH` in P2,
`FEAT_RAS_CALLBACKS` in P3, `FEAT_PAGE_MANIFEST` in P4A, and `FEAT_BURST_FENCED_WRITES` with its
P5A/P5B sync and burst work [SPEC §2.1] [PLAN §2].  No future feature, opcode or callback is claimed
implemented by this section; the P0 foundations described below do not enable any of them.

### 8.1 On-path replay-with-corruption and Stage-1-verified NACKs

An on-path network adversary can replay a captured frame after corrupting its payload or ciphertext
rather than forging a new frame from scratch.  The P1 NACK rule emits a NACK only after Stage 1
Header MAC verification succeeds and Stage 2 Payload MAC verification fails; this resists off-path
forgery but is **not spoof-proof**, because an on-path attacker who replays a Stage-1-valid frame with
corrupted payload can provoke NACKs within the rate limits [SPEC §3.5] [SPEC §11.2].  Receivers are
specified to deduplicate NACKs by the full transport identity `(session, direction, generation,
BulkPage, seq_nonce)`, apply per-sequence cooldown and aggregate rate limits, suppress NACKs for
already acknowledged sequences, and bound NACK-history state; a duplicate valid frame refreshes an
ACK without redispatched VFS, stream, pager or application delivery [SPEC §3.1] [SPEC §3.5]
[PLAN P1.5, P1.6].  P0 supplies only the detailed ingress outcome that distinguishes a
Stage-1-pass/Stage-2-fail rejection (`payload_mac_failed`) from earlier failures while keeping
fail-closed behavior for callers that do not opt in; P0 emits no NACK, and the feature bit stays
disabled [PLAN P0.4] [RFC 4.4].  Status: P0 ingress foundation only; NACK generation and rate
limiting are not implemented until P1 (Phase 22).

### 8.2 Downgrade negotiation, required-feature mount policy and legacy retry

An on-path adversary can strip or replace the optional `Tversion`/`Rversion` tails to force a legacy
or zero feature mask and silently disable a guarantee a mount required.  The approved P0 encoding
accepts only `Tversion` trailing lengths 0 or 4 and `Rversion` trailing lengths 0, 2 (epoch) or 6
(epoch plus mask); a missing mask means zero; the negotiated mask is `client & server &
dependency_closure(client & server)` and must be a subset of the client offer [SPEC §2.1]
[RFC 6.1.1] [PLAN P0.2].  Unknown bits are ignored through intersection and are never enabled;
dependency closure clears `FEAT_SACK_NACK` when `FEAT_DATAGRAM_WINDOW` is absent and
`FEAT_MULTIPATH` when `FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK` is absent [SPEC §2.1]
[RFC 6.1.1].  A new server treats a legacy offer as zero; a new client treats a legacy reply as
zero; because an old server can reject the new `Tversion` tail, the client may reconnect once
without the tail and continue with all features disabled.  Mount policy must be able to require
selected features, and missing required bits fail closed (`RequiredMissing`) rather than proceeding
with a downgraded mask [SPEC §2.1] [PLAN P0.3].  Complete version frames, including optional tails,
are absorbed into the authenticated handshake transcript so the chosen mask is authenticated
[SPEC §2.1].  Status: P0 negotiation, policy and transcript foundations in Phase 21; all bits
default to zero and the feature-aware tails enable no feature in P0.

### 8.3 Callback tag/kind confusion, QID/generation validation and lease bodies

Server callbacks share the Control tag range `0x8000..=0xFFFE` between current lease revocations and
the future RAS event pair, so a stale or malicious acknowledgement could otherwise retire a
different pending callback or confuse producers.  P0 allocates callback tags per session with
explicit `pending_kind = LeaseRevoke | RasEvent` tracking; acknowledgements match by tag and kind,
and lease acknowledgements additionally validate the pending QID path and lease generation, rejecting
tag, kind, QID or generation mismatches without mutating lease state [SPEC §6.2] [PLAN P0.6].  The
same P0 landing makes the exact `Tlease_revoke` body (`qid_path[8]`, `lease_gen[8]`,
`target_mode[1]`, `num_blocks_le[4]`, checked `num_blocks * 8` range bytes) and `Rlease_ack` body
(`qid_path[8]`, `lease_gen[8]`, `client_status[1]`) current, rejecting checked-overflow, truncated
or trailing range bytes [RFC 6.3.3] [PLAN P0.1].  RAS `Tfault_event`/`Rfault_ack` is future P3 work:
the `RasEvent` pending kind exists so correlation is ready, but RAS dispatch, delivery and
lease-isolation gates land in P3 (Phase 24) [SPEC §6.1-6.2] [PLAN P3].  Status: P0 callback
correlation and lease-wire validation foundations; no RAS callback is implemented or enabled in P0.

### 8.4 Asynchronous callback producer ordering and idle callback pump

Concurrent Control producers (lease revocation now, RAS events later) could otherwise interleave
sealing and writes, inverting sequence numbers or wire order; an idle client that services callbacks
only before another RPC could also stall revocations or deadlock against ordinary RPCs.  P0 provides
the ordered Control seal/write queue foundation, per-session pending-kind tracking and an
asynchronous idle callback pump hook so callbacks are serviced while applications are idle, with no
deadlock against ordinary RPCs and no sequence or write reordering among concurrent producers
[SPEC §6.2] [PLAN P0.6, P0.7].  Monotonic timers for ACK delay, RTO, revocation and rekey deadlines
run from the monotonic tick counter rather than a wall clock, and datagram mode is explicit
configuration rather than a constructor default [PLAN P0.8].  The P0 gate
`aead_control_callback_pump_services_idle_client_in_order` pins the idle-pump and ordering contract;
the P3 gates repeat the proof with real RAS producers once that feature lands (Phase 24).  Status:
P0 pump/queue/timer foundations; future RAS delivery and its concurrent-producer ordering are not
implemented until P3.

---

## 9. Wave 1 resilience protections (2026-12-23, P1/P3/P4B)

**Status.** Wave 1 lands on branch `aead/integration` (not `main`) and is
host-tested with the default and scalar crypto backends.  Owner `port/src`
diff approval and `main` landing are pending, and q35 boot-to-rio venue
evidence is outstanding.  P1 (`FEAT_SACK_NACK` requiring
`FEAT_DATAGRAM_WINDOW`) and P3 (`FEAT_RAS_CALLBACKS`) are implemented behind
explicit mount/server policy: `IMPLEMENTED_FEATURES` and default policies remain
zero, so legacy peers and default boot behavior are unchanged.  P4B has no wire
feature bit.  The rows below state what the landed code does; they do not
extend the scope boundary in section 1 or claim live hardware validation.

### 9.1 P1 reliable BulkPage (Phase 22, integration)

| Protection, as landed | Attacker addressed | Source | Status |
|------------|--------------------|--------|--------|
| Reliable retransmission replays the exact retained sealed inner packet (`AeadHeader`, TLVs, Header MAC, ciphertext, Payload MAC) verbatim, so retransmission cannot reuse a `(cipher_key, nonce)` pair with changed plaintext or refreshed TLVs; only the outer route shim may be fresh | On-path network adversary | [SPEC §3.4] [RFC 4.5.1, 6.3.6] [PLAN P1.3, P1.4] | implemented in integration and host-tested (`aead_transport_retransmit_exact_bytes_and_sequence_floor`); not on `main`; q35 venue evidence outstanding |
| Bounded memory and sequence/replay resistance: admission enforces `ack_floor`, the 48-frame sequence distance, and the per-direction retained-byte ceiling (512 KiB default, hard `48 * 32 KiB`), returning backpressure before sealing; the lane `ReplayWindow` still governs acceptance; transport ACK means only authenticated receive acceptance and never advances a VFS commit cursor or durable state | On-path network adversary; resource exhaustion | [SPEC §3.1, §3.3] [RFC 4.4, 4.5.1] [PLAN P1.2, P1.3] | implemented in integration and host-tested (`aead_transport_retained_byte_and_sequence_backpressure`, `aead_transport_sack_sentinel_and_retirement_arithmetic`); not on `main`; q35 venue evidence outstanding |
| NACK generation is limited to off-path forgery: a NACK is emitted only after Stage 1 Header MAC verification passes and Stage 2 Payload MAC verification fails; an on-path replay-with-corruption can still provoke NACKs, bounded by full-identity dedup, covered-sequence suppression, 20 ms per-sequence cooldown, 16-per-100 ms aggregate rate limiting, a 128-entry history, and tolerance of standalone ACK loss; duplicate valid frames refresh ACK state without redispatch | On-path network adversary (replay-with-corruption); off-path forger | [SPEC §3.5, §11.2] [RFC 4.4, 6.3.6] [PLAN P1.5, P1.6] | implemented in integration and host-tested (`aead_transport_stage1_verified_nack_and_cum_ack`, `aead_transport_duplicate_valid_frame_refreshes_ack_without_redispatch`); not spoof-proof; not on `main`; q35 venue evidence outstanding |
| Rekey drain and cancellation fail closed: each endpoint pauses its own BulkPage send direction and drains retained generation-`g` frames before its MARKER; session-wide `REKEY_CANCEL = 3` (candidate `g + 1`, zero confirm) is honoured only before any direction cuts over and below hard sequence ceilings, preserving unacknowledged generation-`g` data; MARKER/CANCEL crossing, post-cutover cancellation, invalid candidate/confirm/state, or inability to resume fails closed and zeroizes the session | On-path network adversary; desynchronization or premature key switch | [SPEC §3.7] [RFC 6.3.5] [PLAN P1.9] | implemented in integration and host-tested (`aead_transport_rekey_drains_client_and_server_bulk_directions`, `aead_transport_rekey_cancel_valid_in_either_direction_before_cutover`, `aead_transport_rekey_marker_cancel_crossing_fails_closed`, `aead_transport_rekey_never_resumes_cutover_generation`); not on `main`; q35 venue evidence outstanding |

### 9.2 P3 RAS callbacks and binary producers (Phase 24, integration)

| Protection, as landed | Attacker addressed | Source | Status |
|------------|--------------------|--------|--------|
| RAS callback spoof and validation resistance: `Tfault_event`/`Rfault_ack` are gated on negotiated `FEAT_RAS_CALLBACKS`, travel on Control with server callback tags `0x8000..=0xFFFE`, an all-zero `FidHandle`, exact 60-byte event and 9-byte ACK bodies, and no TLVs; kind/severity/reserved and `pid == u32::MAX => proc_gen == 0` rules are checked; `source_node_id` must match the bound authenticated peer, and an unbound peer rejects events; malformed input is acknowledged `Invalid` without enqueueing | On-path network adversary; spoofing peer or malformed callback sender | [SPEC §6.1] [RFC 6.1.3, 6.3.7] [PLAN P3.1, P3.2] | implemented in integration and host-tested (`aead_control_proactive_fault_callback_delivers_ras`); not on `main`; q35 venue evidence outstanding |
| Deduplication, bounded ring overflow, ordered delivery, and lease isolation: events deduplicate by `(subscription_epoch, source_node_id, event_seq)`; a duplicate is ACKed `Accepted` without re-enqueueing; older unseen sequences are `Stale`; the bounded ring discards the oldest info/warning or incoming info/warning (or oldest event for critical when full) and increments a persistent overflow counter; one ordered Control queue and tag/kind correlation prevent producer sequence/write inversion; RAS ACKs never touch lease-broker state; the asynchronous idle callback pump delivers without another RPC | Malicious or unresponsive client; replayer; event-flood resource pressure | [SPEC §6.1, §6.2] [RFC 6.3.7] [PLAN P3.2, P3.3, P3.7] | implemented in integration and host-tested (`aead_control_ras_duplicate_ack_without_reenqueue`, `aead_control_ras_ring_overflow_accounting`, `aead_control_ras_ack_correlation_never_mutates_lease`, `aead_control_concurrent_producers_preserve_sequence_write_order`); not on `main`; q35 venue evidence outstanding |
| Malformed or truncated OBIN reads fail cleanly: `EXT_OBINARY` is latched per open; versioned bounds-checked binary `/proc/<pid>/status` and binary `/dev/ras/events` (60-byte records) and `/dev/ras/overflow` (8-byte count) reject unaligned offsets, partial/truncated reads, bad magic/version/lengths, and invalid field bounds; ASCII defaults are unchanged; current producer hooks (mesh/union/GPU/migration/RK3588 thermal) publish through `publish_local_event` with placeholder node ids where no authenticated local identity is bound | Malicious local process; malformed device input | [SPEC §6.2] [RFC 4.5.2] [PLAN P3.4, P3.5, P3.6] | implemented in integration and host-tested (`aead_obinary_ras_and_proc_reject_unaligned_or_truncated_reads`, `aead_ras_sources`); hooks are host-tested, not a claim of live hardware sources; general Phase 19 `OBIN-01` producers are not claimed current; not on `main`; q35 venue evidence outstanding |

### 9.3 P4B NUMA-local allocation (Phase 26, integration)

| Protection, as landed | Attacker addressed | Source | Status |
|------------|--------------------|--------|--------|
| NUMA placement is a local optimization, not a security boundary: it adds no isolation, encryption, or attestation guarantee and does not alter the hardware MMU boundary or authenticated transport; absent, malformed, or empty firmware topology falls back to domain 0 and single-domain behavior/correctness are unchanged; local shortage falls back to remote memory before eviction or artificial OOM | None (design boundary; not an isolation mechanism) | [SPEC §9] [RFC 9.2.1] [PLAN P4B.1-P4B.3, P4B.6] | implemented in integration and host-tested (`numa_local_allocation_and_remote_fallback`, `numa_single_domain_fallback_is_unchanged`); firmware topology tested with synthetic ACPI/DT fixtures; not on `main`; q35 venue evidence outstanding |
| Fault-local placement is scoped to out-of-place materialization only: in-place pages stay at their staging cipher-frame placement with `DomainHint::NONE` and are excluded from the guarantee; 2 MiB superpages never span domains; free-to-origin-domain, high-water refill, zeroing, pin exclusion, and eviction are preserved; no NIC-DMA or device-aware placement was added | None (correctness and side-channel hygiene, not a new boundary) | [SPEC §9] [RFC 9.2.1] [PLAN P4B.4, P4B.5] | implemented in integration and host-tested (`numa_out_of_place_fault_frame_is_fault_local`, `numa_superpage_never_spans_domains`, `numa_pin_highwater_eviction_and_zeroing_preserved`, `numa_free_returns_to_origin_domain`); NIC-DMA placement remains future work; not on `main`; q35 venue evidence outstanding |

---

## 10. Wave 2 resilience protections (2026-12-23, P2/P4A/P5A)

**Status.** Wave 2 lands on branch `aead/integration` (not `main`) and is
host-tested with the default and scalar crypto backends.  Owner `port/src`
diff approval and `main` landing are pending, and q35 boot-to-rio venue
evidence is outstanding.  P2 (`FEAT_MULTIPATH` requiring
`FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK`), P4A (`FEAT_PAGE_MANIFEST`), and P5A
(`FEAT_BURST_FENCED_WRITES`) are implemented behind explicit mount/server
policy: `IMPLEMENTED_FEATURES` and default policies remain zero, so legacy
peers and default boot behavior are unchanged.  P4A's mount-specific
`PageRefetcher` registration remains policy integration; P5A does not
implement the P5B NVMe burst journal or asynchronous local completion.  The
rows below state what the landed code does; they do not extend the scope
boundary in section 1 or claim live hardware validation.

### 10.1 P2 BulkPage multipath (Phase 23, integration)

| Protection, as landed | Attacker addressed | Source | Status |
|------------|--------------------|--------|--------|
| Route hijack and endpoint movement require full inner authentication: the outer 40-byte `MeshRouteHeader` is an untrusted routing hint checked only for local/peer node ids and payload length; configured/control-plane seed endpoints come from the route-table API, while a newly observed data-plane endpoint is admitted or rebound only after Stage 1 Header MAC and Stage 2 Payload MAC verification plus existing peer/source validation; replayed, malformed, or MAC-failing datagrams never admit or move an endpoint.  Each authenticated `MeshPeer` holds a fixed four-route table shared by client and server adapters, and when full only a `Failed` slot may be rebound; `path_epoch_le` is rekey-only (`generation() as u16`) while local `route_epoch` tracks endpoint movement, health, and failover | On-path network adversary; spoofed route hint or endpoint mover | [SPEC §4] [RFC 4.1] [PLAN P2.1, P2.2] | implemented in integration and host-tested (`only_two_stage_authenticated_source_change_admits_a_route`, `receive_detailed_replay_drops_without_moving_the_endpoint`, `aead_transport_path_epoch_changes_only_on_rekey`, `route_table_is_fixed_capacity_and_health_isolated_from_path_epoch`); not on `main`; q35 venue evidence outstanding |
| Per-stream ordering, no duplicate delivery, and global replay/byte bounds: BulkPage-only affinity by `stream_id` or RPC tag; new independent work takes healthy routes round-robin while frames within a stream never round-robin; at most one unacknowledged data frame per stream/RPC including failover; timeout/NACK retransmission replays the exact retained sealed inner packet on a healthy alternate route with a fresh outer shim; the P1 global 48-frame, replay-window, and 512 KiB/hard `48 * 32 KiB` bounds govern all routes; bounded route health/RTT/failure counters integrate with soft-mount and mesh replica health.  Metadata/Control and TCP behavior are unchanged; metadata multipath, reliable-ordered TCP multipath, multiple outstanding frames per stream, same-stream reorder buffering, and latency-weighted scheduling are not current | On-path network adversary; replayer; reordering/duplication; resource exhaustion | [SPEC §4, §1] [RFC 4.4, 6.3.2] [PLAN P2.3-P2.7] | implemented in integration and host-tested (`aead_transport_multipath_striping_and_route_failover`, `aead_transport_multipath_one_outstanding_per_stream`, `aead_transport_route_failover_replays_identical_inner_packet`, `aead_transport_multipath_respects_global_replay_and_byte_windows`, `aead_p2_main_integration_multipath_eight_streams`); not on `main`; q35 venue evidence outstanding |

### 10.2 P4A pager integrity manifests and recovery (Phase 25, integration)

| Protection, as landed | Attacker addressed | Source | Status |
|------------|--------------------|--------|--------|
| Corrupted packet/ciphertext is caught before commit: a manifest-bound page digest (`BLAKE3(plaintext[..valid_len] || zeroes[valid_len..4096])`) is verified after suffix zeroing and before the architecture commit routine; the 32-byte comparison is constant time, the scratch page is zeroed on mismatch, and a mismatch returns `MemoryIntegrityMismatch` with zero commits and no user mapping and quarantines the ticket/PFN; an unchanged quarantined ticket cannot be retried | Physical/memory corruption after ingress; corrupted ciphertext or page bytes | [SPEC §5.2, §5.3] [RFC 4.5.3, 9.1.1] [PLAN P4A.4-P4A.6] | implemented in integration and host-tested (`aead_pager_catches_post_ingress_dram_bit_flip`, `aead_pager_short_tail_digest_covers_canonical_zero_suffix`, `aead_pager_corrupted_ticket_cannot_retry_unchanged`); not on `main`; q35 venue evidence outstanding |
| Manifest identity binding and transient short-read handling: explicit `PageManifestCapability` opt-in means mutable/default `SimpleVfs` is not content-addressed by volatility alone; authority id, QID path/version, first page index, entry count, and `valid_len` are bound to the authenticated request/handle; only eligible `Rread`/`Rstream` replies carry manifests; a transient short read is not staged as an authoritative zero suffix; the 328-byte worst-case record is included in msize and read-capacity accounting; unknown advisory bits are skipped only after framing checks | Malicious or defective authority/manifest; identity or page-index confusion; zero-suffix inflation; msize bypass | [SPEC §5.1, §5.2] [RFC 4.5.3, 5.2.1, 6.2.2] [PLAN P4A.1-P4A.3] | implemented in integration and host-tested (`aead_pager_manifest_rejects_wrong_identity_index_or_valid_len`, `aead_pager_manifest_overhead_never_exceeds_msize`); not on `main`; q35 venue evidence outstanding |
| Quarantine and recovery run outside trap context, and retiring-generation mismatch fails closed: no network RPC executes in trap context; recovery uses a bounded queue and bounded retries with park/wake-or-fail; worker refetch validates identity/valid_len/digest and clean restage resets retry count; retiring-generation mismatch quarantines the bad slot, clears remaining retiring-generation slots and sidecars with frame cleanup, fails the session closed with retiring-generation key scrub, and returns `MemoryIntegrityMismatch` with no in-drain refetch or recovery queue entry; architecture recovery fails closed with `MemoryIntegrityMismatch` when no provider is installed.  Mount-specific `PageRefetcher` registration remains policy integration; direct-frame manifest integration uses `aead_loop`/`pager_bridge` APIs; migration, sparse-zero, and LZ4 remain unchanged and outside scope | Post-ingress corruption; corrupted-ticket replay; rekey drain window; trap-context reentrancy | [SPEC §5.3] [RFC 9.1.1] [PLAN P4A.4-P4A.9] | implemented in integration and host-tested (`aead_pager_worker_refetch_runs_outside_trap_context`, `aead_pager_retiring_generation_mismatch_fails_closed`, `p4a_scope_excludes_sparse_lz4_and_migration`); host tests install a provider; mount-specific registration remains policy integration; not on `main`; q35 venue evidence outstanding |

### 10.3 P5A lease correctness and durable sync (Phase 27, integration)

| Protection, as landed | Attacker addressed | Source | Status |
|------------|--------------------|--------|--------|
| Stale generation and wrong client are rejected: mandatory `EXT_LEASE_FENCE` bit 7 binds `client_id_le[4]` to the authenticated pooled-client context and fid owner; below-current generations are rejected as stale (`Estale` equivalent), above-current as invalid, mismatched client/owner or non-exclusive writes as permission denied (`Eperm` equivalent), and a missing fence is refused; older peers fail closed on the unknown mandatory bit; `FEAT_BURST_FENCED_WRITES` is default-disabled behind explicit policy | Malicious or stale client; replayed old-generation write; downgrade/nonce misuse | [SPEC §7.2] [RFC 4.5.4, 6.1.1] [PLAN P5A.4] | implemented in integration and host-tested (`aead_lease_fenced_write_rejects_stale_client_or_generation`); not on `main`; q35 venue evidence outstanding |
| Lease ownership/ACK validation, dirty tracking, and revoke barriers: exclusive-write grants/revocation/downgrade are real and propagate nonzero lease generations and modes through `EXT_QID_VOLATILITY`; `Rlease_ack` validates tag/kind, QID, generation, target, and status; dirty byte ranges are tracked/merged and quiesced during revoke snapshots; the five-second timeout fences only silent clients, bumps the generation, rejects late old-generation writes and late ACKs; the client revoke barrier drains plus `Tsync` before `Rlease_ack` and emits no false success on failure; stale/below/above/mismatch fence rejection is enforced at the server | Malicious or unresponsive client holding leases; stale ACK/replay; lease ownership confusion | [SPEC §6.2, §7.3] [RFC 4.5.4, 6.3.3] [PLAN P5A.1-P5A.3, P5A.7] | implemented in integration and host-tested (`aead_lease_exclusive_grant_and_revoke_roundtrip`, `aead_lease_ack_validates_tag_kind_qid_generation_and_status`, `aead_lease_revoke_timeout_never_emits_false_success`); not on `main`; q35 venue evidence outstanding |
| False durable acknowledgement is prevented: the four tiers (Transport ACK, Remote Write Completion, Authoritative Commit, Durable Commit) remain distinct; `Rsync` is emitted only after `ExportVfs::sync` succeeds (the default hook honestly refuses); a dirty close or sticky-error close drains plus `Tsync` before `Tclunk`, and a failed barrier emits no wire `Tclunk` while retaining the local handle and dirty/sticky state; failures set a sticky writeback error and publish RAS kind-5 telemetry.  P5A has no persistent local journal and no asynchronous local completion; P5B NVMe burst journal is not current, and synchronous writes remain the legacy/synchronous path | Server/VFS failure; false durability claim; crash/replay ambiguity | [SPEC §7.1, §7.3] [RFC 6.1.4, 6.3.8] [PLAN P5A.5, P5A.6] | implemented in integration and host-tested (`aead_tsync_success_means_exportvfs_durable_commit`, `aead_lease_revoke_timeout_never_emits_false_success`); P5B journal/asynchronous completion not current; failed-close retention is local in-memory handle/dirty state; not on `main`; q35 venue evidence outstanding |

---

## 11. Wave 3 resilience protections (2026-12-23, P5B)

**Status.** Wave 3 lands on branch `aead/integration` (not `main`) and is
host-tested with the default and scalar crypto backends.  Owner `port/src`
diff approval and `main` landing are pending; q35 boot-to-rio venue evidence
is outstanding, and no real hardware `#S`/NVMe power-cut venue run has been
performed (GATE-VENUE outstanding; host gates use fault-injecting block-device
models).  P5B reuses negotiated `FEAT_BURST_FENCED_WRITES` and requires the
programmatic `MNT_BURST_BUFFER` mount policy plus an attached `BurstBuffer`
and a valid ExclusiveWrite lease; `IMPLEMENTED_FEATURES` and default policies
remain zero, so legacy peers and default boot behavior are unchanged.
`MNT_BURST_BUFFER` is not yet wired through `namec` `mount(2)` flags, recovery
is a privileged Rust API rather than a `#` device, local journaled completion
applies to `Mnt::write` (`Tstream` remains synchronous), and P6A/P6C were not
implemented by P5B (they land in Wave 4, section 12).  The rows below state what the landed code does; they do
not extend the scope boundary in section 1 or claim live hardware validation.

### 11.1 P5B burst journal and asynchronous drain (Phase 28, integration)

| Protection, as landed | Attacker addressed | Source | Status |
|------------|--------------------|--------|--------|
| Local journal commit is not remote durability: under `MNT_BURST_BUFFER` and a valid Leased ExclusiveWrite lease, a synthetic local `Rwrite` success means only that the body flush plus FUA commit marker completed in the persistent local block journal; the four tiers (Transport ACK, Remote Write Completion, Authoritative Commit, Durable Commit) remain distinct. Draining records plus `Tsync`/`Rsync` is required for remote Durable Commit, and reclamation occurs only for the contiguous durable prefix after the new recovery watermark is persisted; a flush/FUA failure returns no local success and marks no dirty range | Server/VFS failure; false durability claim; crash ambiguity | [SPEC §7.1, §7.4] [RFC 6.3.8, 7.2] [PLAN P5B.1-P5B.4] | implemented in integration and host-tested (`aead_burst_rwrite_waits_for_persistent_local_commit`); not on `main`; hardware `#S`/NVMe power-cut venue outstanding (fault-injecting host models only) |
| Stale generation never overwrites a newer owner: every journal record carries `client_id` + lease generation; drain sends the record's recorded fence (not the live fid's newer generation), in ascending sequence order preserving overlapping writes; batches never mix identities or qids; `stale`/`stale generation`/`invalid lease generation`/`permission denied`/`client fenced` fence errors quarantine the qid/generation and invalidate the local lease instead of retrying; a read-only shared lease or invalidated lease cannot take the burst path | Malicious or stale client; replayed old-generation drain; lease downgrade/ownership confusion | [SPEC §7.2, §7.4] [RFC 4.5.4, 7.2] [PLAN P5B.4, P5B.5, P5B.7] | implemented in integration and host-tested (`aead_burst_stale_generation_never_overwrites_new_owner`, `aead_burst_overlapping_writes_preserve_order`); not on `main`; hardware venue outstanding |
| Revocation priority and no false ACK: revocation barriers use a bounded priority queue serviced before ordinary drain batches; a revoke barrier drains pending records then completes `Tsync`/`Rsync` before `Rlease_ack` status 0; failure or revoke timeout emits no success `Rlease_ack`, sets the sticky writeback error, publishes RAS kind-5 telemetry, quarantines undrained ranges, and invalidates the local lease while the server's five-second timeout fences the stale generation | Malicious or unresponsive client holding leases; false revoke success; stale write after fencing | [SPEC §7.3, §7.4] [RFC 6.3.3, 7.2] [PLAN P5B.4, P5B.5, P5B.7] | implemented in integration and host-tested (`aead_lease_burst_buffer_flushes_before_revoke_ack`, `aead_burst_revoke_timeout_quarantines_without_false_ack`); not on `main`; hardware venue outstanding |
| Bounded crash recovery and quarantine: `BurstBuffer::open` validates both alternating superblocks and every record slot; uncommitted marker-zero records are ignored/counted, torn/corrupt records and invalid metadata are rejected/counted, and every valid committed record above the persisted watermark is recovered in sequence order and drained idempotently; partial/torn records are never accepted as committed; valid committed records are never silently abandoned; reclamation requires remote Durable Commit and a persisted FUA watermark; quarantine retains undrained ranges rather than discarding them | Crash/power loss; torn or corrupted journal records; replay ambiguity; stale replay over a newer writer | [SPEC §7.4] [RFC 7.2, 11.5] [PLAN P5B.1, P5B.3, P5B.8] | implemented in integration and host-tested (`aead_burst_crash_recovers_or_quarantines_every_committed_record`, `aead_burst_vertical_tracer_journal_drain_recovery_stale`); not on `main`; hardware `#S`/NVMe power-cut venue outstanding |
| Privileged quarantine disclosure and proof-gated replay: quarantined ranges expose sequence, qid path, client id, lease generation, offset/length, and error only via a privileged `RecoveryInterface` (`Mnt::burst_recovery_interface`) governed by a `RecoveryAuthority`; `replay` requires caller privilege, matching authority id and exact recorded range identity, `observed_generation == lease_generation`, and `prove_current` confirmation (the `LeaseRecoveryAuthority` adapter additionally requires the lease broker's current generation and fenced-write validation for the same client/generation); denied, malformed, or stale proofs leave the range quarantined (`Permission`/`InvalidProof`/`NoAuthority`); recovery is API-only, not a `#` device | Unprivileged local process; forged or stale replay proof; overwrite of a newer writer | [SPEC §7.4] [RFC 7.2, 11.5] [PLAN P5B.7] | implemented in integration and host-tested (`aead_burst_revoke_timeout_quarantines_without_false_ack`); `LeaseRecoveryAuthority` adapter wired in `lease.rs`; not on `main`; hardware venue outstanding |
| Sticky errors and no wire `Tclunk` on failed dirty close: drain write/short-reply/`Tsync` failure sets a sticky writeback error on the fid, publishes RAS kind-5 (`WritebackError`) telemetry, and retains journal contents; under `FEAT_BURST_FENCED_WRITES`, a dirty close, sticky-error close, or close with pending/quarantined journal runs the drain + `Tsync` barrier before `Tclunk`; barrier failure emits no wire `Tclunk` and retains the local handle, dirty/sticky state, and journal; a clean close emits `Tclunk` after the barrier | Server/VFS failure; false close or durability success; lost write on close | [SPEC §7.3, §7.4] [RFC 6.3.8, 7.2] [PLAN P5B.6] | implemented in integration and host-tested (`aead_burst_sync_close_and_ras_surface_sticky_errors`); not on `main`; hardware venue outstanding |
| Bounded capacity and application backpressure: journal capacity is bounded by configured record/byte limits and physical slots; overload returns `burst journal full` before any media write; drain batches are bounded (default 8 records / 32 KiB) and never mix identities/qids; the revoke priority queue is bounded (default 16, returning `Full`); quarantine disclosure is bounded by journal capacity; no silent data drop or unbounded queue growth under load | Resource exhaustion by a malicious or heavy writer; unreclaimed queue growth | [SPEC §7.4] [RFC 7.2, 11.5] [PLAN P5B.3, P5B.5] | implemented in integration and host-tested (`aead_burst_capacity_and_backpressure_are_bounded`); not on `main`; hardware venue outstanding |

Additional honest limits: the `kproc` drain worker entry is spawned through
`kproc::spawn_burst_drain_worker` (it is not started automatically at boot in
this landing); `MNT_BURST_BUFFER` is programmatic via
`Mnt::set_mount_flags`/`attach_burst_buffer`; `#S` exposes FLUSH only and
owns no journal semantics; host tests exercise `SimDisk`/`RamSwapDisk`
fault models rather than real NVMe power cuts.

---

## 12. Wave 4 resilience protections (2026-12-23, P6A/P6C)

**Status.** Wave 4 lands on branch `aead/integration` (not `main`) and is
host-tested with the default and scalar crypto backends.  Owner `port/src`
diff approval and `main` landing are pending.  The q35 boot-to-rio venue
evidence and the real multi-QEMU/multi-node venue runs are outstanding
(GATE-VENUE outstanding; host gates use in-process multi-target and
`ExportSession`/sealed-session fixtures).  P6A adds no wire feature bit,
opcode, or TLV and is selected only by explicit checkpoint mount policy;
legacy union behavior is unchanged when no checkpoint configuration is
attached.  P6C adds no new wire opcode, TLV, or feature bit; it reuses
negotiated `FEAT_BURST_FENCED_WRITES` and explicit proxy construction over an
authenticated upstream session.  `IMPLEMENTED_FEATURES` and default policies
remain zero.  The rows below state what the landed code does; they do not
extend the scope boundary in section 1 or claim live venue validation.

### 12.1 P6A rank-private checkpoint sharding (Phase 29, integration)

| Protection, as landed | Attacker addressed | Source | Status |
|------------|--------------------|--------|--------|
| Rank isolation and no cross-layer content merge: a checkpoint mount binds `(run_id, rank, layer_count)` and selects one rank-private target layer with domain-separated BLAKE3 (`r9 9p2000.aead checkpoint layer v1`); segment names include `run-<run_id>-rank-<rank>-`; walk/create stay on the selected layer instead of the first eligible `MCREATE` member; ordinary file I/O stays on that layer, and same-name file contents are never merged, concatenated, or reconstructed.  Directory listings may retain existing union-member merge behavior.  Deterministic sharding is a placement/configuration rule, not a security boundary by itself: it provides no confidentiality, integrity, or anti-collusion guarantee against another rank or mount operator | Confused placement or accidental cross-rank overwrite; rank-output splicing | [SPEC §8, §1, §11.2] [RFC 8.1, 11.6] [PLAN P6A.1-P6A.4] | implemented in integration and host-tested (`aead_checkpoint_rank_private_shard_mapping`, `aead_checkpoint_never_merges_same_name_file_contents`); not a security boundary by itself; not on `main`; real multi-QEMU venue GATE-VENUE outstanding |
| Degraded selected layer refusal and no silent relocation: an already degraded selected active layer returns a clean error on checkpoint walk and create; a soft-mount deadline on the selected layer marks it degraded and fails closed; the rank's active output is never silently moved to another member even when other layers are healthy.  Invalid config, missing/duplicate/malformed options, target-count mismatch, and unsafe segment names are refused cleanly; legacy non-checkpoint union behavior is unchanged | Failed or degraded target causing silent output relocation; malformed mount policy | [SPEC §8, §11.2] [RFC 8.1] [PLAN P6A.1, P6A.2, P6A.5] | implemented in integration and host-tested (`aead_checkpoint_degraded_selected_layer_fails_cleanly`); not on `main`; real multi-QEMU venue GATE-VENUE outstanding |
| Single-mutator compound create with preserved leases: creation uses `Tcompound(Walk -> Create)` (one mutator) and returns the created open fid/handle with `EXT_QID_VOLATILITY` lease grant and capability token on extended/sealed sessions; lease acquisition/release is preserved on the compound prefix path, and a compound combining `Tcreate` and `Twrite` is rejected before any side effect; data writes use a separate `Tstream` or `Twrite`.  Honest limits: mount options are parsed in `port::union` and attached via `Pgrp::bind_with_options`/`set_checkpoint_config`; they are not yet wired through architecture `mount(2)` syscall flags; host gates use an in-process multi-target harness; P6B shared-file reconstruction and byte-range manifests do not exist | Mutation-contract confusion (Create+Write in one compound) or lost lease fencing on create path | [SPEC §8, §7.2] [RFC 6.3.1, 8.1] [PLAN P6A.3] | implemented in integration and host-tested (`aead_checkpoint_create_then_stream_preserves_compound_contract`); options not wired through `mount(2)` flags; not on `main`; real multi-QEMU venue GATE-VENUE outstanding |

### 12.2 P6C I/O forwarding aggregation (Phase 30, integration)

| Protection, as landed | Attacker addressed | Source | Status |
|------------|--------------------|--------|--------|
| Principal/capability isolation and authenticated upstream sessions: each proxy binds one `ForwardIdentity` (`principal_uid`, `peer_node`, `cap_token`, `client_id`) to a negotiated sealed client `Session` with `FEAT_BURST_FENCED_WRITES`; unauthenticated transport/session/peer identities, anonymous principals, zero capabilities, foreign principal/peer/capability bindings, client-id mismatches, and upstreams lacking fenced-write negotiation are refused; named upstream replies must carry the proxy's `EXT_CAP_TOKEN`; foreign lease clients cannot enqueue into another principal's proxy.  Writes carry explicit `EXT_LEASE_FENCE`; `Tsync` uses whole-FID generation and requires matching `Rsync` | Cross-principal or cross-capability forwarding; unauthenticated upstream access; foreign lease injection | [SPEC §8, §7.2] [RFC 8.2, 11.7] [PLAN P6C.1, P6C.5] | implemented in integration and host-tested (`aead_forwarding_preserves_principal_and_overlap_order`); in-process real `ExportSession`/sealed `Session` fixtures only; not on `main`; real two-node forwarding venue GATE-VENUE outstanding |
| Overlap ordering and bounded queues/backpressure: the proxy queue bounds retained records (default 64), payload bytes (default 256 KiB), revoke barriers (default 16), batch records (default 8), and batch bytes (default 32 KiB), counting forwarded-unconfirmed records until Durable Commit; exhaustion returns clean backpressure before any upstream write; deterministic steps service revoke barriers first and form FIFO same-identity/lease/qid batches; only immediately adjacent exact non-overlapping ranges coalesce, while overlapping writes are never coalesced or reordered | Resource exhaustion by a heavy or malicious writer; write reordering/splicing across overlaps | [SPEC §8, §7.1] [RFC 8.2] [PLAN P6C.2] | implemented in integration and host-tested (`aead_forwarding_queue_and_backpressure_are_bounded`, `aead_forwarding_preserves_principal_and_overlap_order`); not on `main`; real two-node forwarding venue GATE-VENUE outstanding |
| Durability-tier distinction and no false durable success: queued proxy `Rwrite` means only `TransportAck` (proxy queue acceptance), a forwarded batch means `RemoteWriteCompletion`, the proxy never claims `AuthoritativeCommit`, and `Tsync`/`sync_lease`/`sync_fenced` report `DurableCommit` only after the queue drains and upstream `ExportVfs::sync` succeeds (`Rsync`); upstream write/sync failures are sticky, retain unconfirmed records, surface `Rerror` rather than false success, and block new forwards; only a later successful upstream Durable Commit clears a non-fatal sticky error; failed revoke barriers emit no acknowledgement and stay pending for retry | False durability acknowledgement; silent data loss or retry over a failed upstream | [SPEC §7.1, §8] [RFC 7.1, 8.2, 6.3.8] [PLAN P6C.3, P6C.4] | implemented in integration and host-tested (`aead_forwarding_tsync_waits_for_upstream_durable_commit`, `aead_forwarding_failure_never_returns_false_success`); not on `main`; real two-node forwarding venue GATE-VENUE outstanding |
| Stale generation rejection, revocation priority, and restart/reconnect sticky uncertainty: `ForwardVfs` validates lease identity/generation against bound/invalidated state and an optional `LeaseBroker` before enqueue/forward/barrier/sync; stale/below-current and mismatched client/generation are rejected and quarantined, never forwarded; revocation quiesces writes and queues drain+sync priority; restart (`export_state`/`restore`) and `reconnect` preserve identity, queue order, lease fences, revocations, invalidations, quarantine, open paths/modes, and sticky state, and retain unconfirmed writes as sticky uncertainty (`forwarding: proxy restarted before durable commit` / `forwarding: upstream reconnect before durable commit`) until an ordered durable replay plus fresh upstream sync succeeds.  Honest limits: host fixtures are in-process real `ExportSession`/sealed `Session` boundaries; no real two-node forwarding venue or on-wire proxy-process crash/restart test (GATE-VENUE outstanding); no P6B reconstruction, metadata multipath, pager prefetch, or fake asynchronous success | Stale old-generation forwarding after ownership change; lost ordering/fence state across restart or reconnect | [SPEC §7.2, §8] [RFC 4.5.4, 8.2, 11.7] [PLAN P6C.5, P6C.6] | implemented in integration and host-tested (`aead_forwarding_stale_generation_is_rejected`, `aead_forwarding_proxy_restart_preserves_identity_and_ordering`, supporting revoke-barrier/tracer pins); not on `main`; real two-node forwarding venue GATE-VENUE outstanding |

Additional honest limits: P6A mount options are programmatic through
`Pgrp::bind_with_options`/`set_checkpoint_config`, not yet wired through
`namec` `mount(2)` syscall flags; P6A and P6C host gates are in-process
multi-target/`ExportSession` fixtures, and no real multi-QEMU checkpoint
venue or two-node forwarding proxy-process wire-restart venue has been run
(GATE-VENUE outstanding); P6B shared-file reconstruction remains future work
requiring a separately approved manifest specification and is not claimed
implemented.

---

## Sources

- AC: `docs/plan_r9_architecture_code_compendium_v3_0.md`, the v3.0 architecture compendium
  (2026-11-25).  `[AC 1]` is its section 1 (Architectural Mandate & v3.0 Direction Changes),
  `[AC 2]` the workspace crate and safety boundaries, `[AC 5]` the `9P2000.aead` wire fabric and
  cluster extensions, `[AC 7]` storage, graphics and toolchain targets.
- IG: `docs/r9_implementation_guide_for_agentic_developers_v3_0.md`, the v3.0 implementation guide
  (2026-11-25).  `[IG 2]` is its realigned roadmap table.
- RFC: `.planning/rfc-9p2000-aead.md`, the `9P2000.aead` protocol specification, as amended through
  Phase 4 and the 2026-12-23 Wave 1, Wave 2, Wave 3, and Wave 4 landings (P0 §6.1.1/§6.3.3, P1 §§4.3-4.5.1/6.1.2/6.3.5-6.3.6,
  P2 §4.1/§6.3.2, P3 §§4.5.2/6.1.3/6.3.7, P4A §§4.5.3/5.2.1/6.2.2/9.1.1, P4B §9.2.1,
  P5A §§4.5.4/6.1.4/6.3.3/6.3.8, P5B §7.2/§11.5, P6A §8.1/§11.6, P6C §7.1/§8.2/§11.7,
  Appendix A.1-A.3).  Where its zero-copy paging
  and cryptographic-memory sections differ from the v3.0 documents, the v3.0 documents win.
- SPEC: `docs/9p2000-aead-improvements-spec.md`, the approved 2026-12-23 `9P2000.aead` resilience
  improvements specification.
- PLAN: `docs/9p2000-aead-improvements-implementation-plan.md`, the 2026-12-23 detailed
  implementation plan for the resilience program.
- PT: `.planning/r9-permissions-and-test-plan.md`, the permissions and test plan.  Its
  cryptographic-memory tests (4.1, 4.2) are dropped with the rescope and are not cited here.
- `.planning/PROJECT.md`: the Key Decisions table, including the 2026-11-25 rescope rows, and the
  notes N1 to N11 named in section 7.
- `.planning/ROADMAP.md`: the phase numbers in section 5.
- The superseded documents (`.planning/r9-architecture-and-code-v4.md`,
  `.planning/r9-implementation-guide-amended-v3.md`) are kept for history only; where they disagree
  with the v3.0 documents, the v3.0 documents win.
