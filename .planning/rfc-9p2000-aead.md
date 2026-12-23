# **RFC: The 9P2000.aead Protocol Specification**

Network Working Group                                     Plan r9 Architecture Group  
Request for Comments: 9200                                                J. Doe, Ed.  
Category: Standards Track                                           Plan r9 Systems  
Updates: 9P2000, 9P2000.u, 9P2000.e                                   December 2026

## **Abstract**

This document specifies **9P2000.aead**, an authenticated, zero-copy, mesh- and cluster-scale evolution of the Plan 9 File Protocol (9P). 9P2000.aead preserves Plan 9's universal "everything is a file" philosophy and closed system-call surface while addressing the historical scaling and wide-area bottlenecks of distributed 9P: synchronous round-trip amplification on metadata-heavy paths, absence of protocol-level cache coherence, head-of-line blocking on single-stream transports, server memory exhaustion from stateful handle tracking, and sequential search latency across multi-machine union directories.  
The protocol defines a two-stage authenticated encryption envelope: a 28-byte header and 8-byte-aligned extension TLVs protected by a 16-byte pre-allocation Keyed BLAKE3 Header MAC, followed by an optional exact-length ChaCha20 ciphertext body protected by a 32-byte Keyed BLAKE3 Payload MAC. It introduces multi-lane transport multiplexing (Control, Metadata, BulkPage) over reliable streams and lossy multi-hop mesh datagrams, 1-RTT mutual authentication via Noise\_IKpsk2 in factotum, a hybrid file-handle architecture combining 128-bit volume-scoped stateless capabilities (StatelessCap) with lock-free generational slab handles (StatefulHandle), five new message pairs (Tcompound/Rcompound, Tstream/Rstream, Tlease\_revoke/Rlease\_ack, Treclaim/Rreclaim, and Trekey/Rrekey), explicit resource volatility contracts, Roaring Bitmap union filters, and an in-kernel legacy translation gateway.

## **1\. Introduction & Problem Statement**

The 9P protocol originated in Bell Labs' Plan 9 operating system to provide a uniform, network-transparent interface connecting user terminals, multiprocessing CPU servers, and file engines. While classic 9P excels on low-latency, trusted local area networks, deploying it across high-density compute clusters, multi-tenant virtualized fabrics, and partition-prone wireless or wide-area meshes exposes six structural bottlenecks:

> 1. **Synchronous RPC Amplification:** Standard 9P requires a sequential request (T-message) and response (R-message) for every step. Walking a path, opening a file, reading a small payload, and closing the handle requires at least four sequential round-trips (Twalk, Topen, Tread, Tclunk), causing network RTT to dominate execution latency across routed or multi-hop links.  
> 2. **Absence of Protocol-Level Cache Coherence:** Because Plan 9 unifies persistent storage with dynamic synthetic devices (/proc, /net, /dev), base 9P omits client caching contracts and server invalidation callbacks. Clients query the remote server on every access, creating severe serialization storms on shared binaries and datasets.  
> 3. **Throughput Ceilings & Padding Amplification:** Standard 9P caps single-request throughput at \\text{msize} / \\text{RTT} without streaming primitives, while naive fixed-page wire padding inflates tiny interactive or synthetic-device reads across constrained wireless links.  
> 4. **Single-Stream Multiplexing & Head-of-Line Blocking:** Multiplexing unrelated processes and traffic classes onto one ordered TCP stream stalls control, flush, and metadata walks behind bulk data transfers or single packet drops, while raw IP:port mounts break when mobile mesh nodes roam across networks.  
> 5. **Stateful File Handle Memory Exhaustion:** Tracking every walked directory and open file in locked server hash tables scales memory consumption and contention linearly with client count.  
> 6. **Sequential Union Directory Traversal Overhead:** Resolving a missing entry across bound union directories (bind \-a, bind \-b) forces sequential probes across every remote layer and exportfs proxy in the namespace.

9P2000.aead resolves these limitations at the wire and mount layers while preserving r9's crate boundaries (crypto, ds, port, and sys) and \#\!\[forbid(unsafe\_code)\] data-structure invariants.

## **2\. Key Words & Terminology**

The key words **MUST**, **MUST NOT**, **REQUIRED**, **SHALL**, **SHALL NOT**, **SHOULD**, **SHOULD NOT**, **RECOMMENDED**, **MAY**, and **OPTIONAL** in this document are to be interpreted as described in BCP 14 (\[RFC2119\], \[RFC8174\]) when, and only when, they appear in all capitals.

> * **Client:** The endpoint initiating 9P requests (T-messages) and mounting remote namespaces.  
> * **Server:** The endpoint exporting file trees, verifying capabilities, and emitting R-messages and asynchronous lease callbacks.  
> * **Mesh Relay:** An intermediate node forwarding end-to-end encrypted 9P2000.aead packets using outer MeshRouteHeader node identifiers without holding session keys.  
> * **NodeId:** A 16-byte cryptographic host address defined as the first 16 bytes of BLAKE3("r9 mesh node id" \|\| static\_x25519\_pubkey).  
> * **FID / Handle:** A protocol reference to a walked path, open file, or synthetic device context—carried either as an 8-byte server-assigned StatefulHandle or an out-of-band 36-byte StatelessCap.  
> * **QID:** A 13-byte server resource identifier comprising qtype\[1\], vers\[4\], and path\[8\].  
> * **MeshLane:** One of three logical transport channels (Control \= 0, Metadata \= 1, BulkPage \= 2\) derived from a shared session secret with independent sequence counters and keys.  
> * **Generational Slab:** A sharded, cache-line-aligned 64-byte Boehm seqlock slot array (ds/src/slab.rs) providing lock-free single-read handle resolution.  
> * **TPHT:** Tiny Pointer Hash Table (ds/src/tpht/), a quotiented open-addressed hash table used for local directory route caches, page caches, and content-addressed indices.  
> * **Roaring Bitmap:** A compressed integer set dynamically selecting Array, Bitmap, or Run-Length Encoded (RLE) containers.

## **3\. Protocol Architecture, Identity & Key Schedule**

9P2000.aead establishes an end-to-end authenticated encryption channel between client and server. The receiver may place eligible ciphertext directly into page-aligned frames and defer decryption to fault time. Neither the data offset in a packet nor its length needs to be page-aligned.

### **3.1 Cryptographic Primitives**

Data-plane and handshake operations rely exclusively on three primitives:

> 1. **Confidentiality:** ChaCha20 stream cipher in the \[RFC8439\] layout using a 256-bit key, a 32-bit block counter, and a 96-bit nonce.  
> 2. **Integrity, Authenticity & Hashing:** BLAKE3 (\[BLAKE3\]) in unkeyed mode for transcript and NodeId hashing, and in 256-bit keyed mode (Keyed BLAKE3) for all message authentication codes and capability tags. Keyed BLAKE3 is the sole MAC of 9P2000.aead; Poly1305 and HMAC-BLAKE3 constructions are not used.  
> 3. **Key Agreement & Extraction:** X25519 Diffie-Hellman inside factotum (Noise\_IKpsk2) paired with HKDF-SHA256 (\[RFC5869\]) for session and per-lane key schedule derivation.

### **3.2 Mutual Authentication via factotum (Noise\_IKpsk2)**

Processes **MUST NOT** transmit long-term identity seeds or private heap keys on the wire. Connection bootstrapping and in-band re-keying delegate asymmetric authentication to userland factotum over /mnt/factotum/rpc using the **Noise\_IKpsk2\_25519\_ChaChaBLAKE3\_BLAKE3** suite:

> * **Prologue & Identity Binding:** Both peers initialize the Noise symmetric state with protocol name "Noise\_IKpsk2\_25519\_ChaChaBLAKE3\_BLAKE3" and prologue "9P2000.aead/factotum". When mounting /net/mesh\!\<NodeId\> or a pinned server record, the initiator mixes the responder's static X25519 public key rs (\<- s) prior to Message 1\.  
> * **Handshake AEAD:** Noise EncryptAndHash encrypts payloads with ChaCha20 starting at block counter 1 and derives a single-use 32-byte Keyed BLAKE3 subkey at block counter 0 to authenticate BLAKE3(h \|\| ciphertext) under domain "r9 noise aead". All-zero X25519 shared secrets **MUST** be rejected.  
> * **1-RTT Exchange (Tauth \+ Twrite \+ Tread):**  
  1. Msg1 (Client \-\> Server, 144 bytes, pattern \-\> e, es, s, ss): Carries ephemeral key e\_c\[32\], encrypted initiator static public key s\_c (32B \+ 32B MAC), and encrypted 16-byte client mount metadata (16B \+ 32B MAC) via Twrite on afid.  
  2. Msg2 (Server \-\> Client, 112 bytes, pattern \<- e, ee, se, psk): Mixes the 32-byte mesh domain pre-shared key (psk, or \[0u8; 32\] when unconfigured), emits e\_s\[32\], and returns an encrypted 48-byte capability grant (cap\_token\[32\] \|\| client\_id\_le\[4\] \|\| server\_epoch\_le\[2\] \|\| reserved\[10\] \+ 32B MAC) via Rread on afid.  
> * **Session Secret Output:** Upon verifying Msg2, both factotum instances derive S\_{\\text{session}} \= \\text{HKDF-Expand}(\\text{ck}, \\text{"9P2000.aead S\\\_session"}, 32), scrub ephemeral handshake state, deliver (S\_{\\text{session}}, \\text{cap\\\_token}, \\text{peer\\\_node\\\_id}) to local devmnt, and scrub the RPC buffer.

### **3.3 Multi-Lane Key Hierarchy & Transcript Chaining**

Transient keys are scoped per **connection, direction, transport lane, and generation**—never per FID. Handle binding is enforced by authenticating FidHandle under the Header and Payload MACs.

> 1. **Bootstrap Transcript (H\_0):** Unkeyed BLAKE3 computed over every plain-framed bootstrap message whole, in exact wire order: Tversion, Rversion, Tauth, Rauth, and every afid Twrite, Rwrite, Tread, and Rread.  
> 2. **PRK Extraction:** \\mathrm{PRK}\_g \= \\text{HKDF-Extract}(\\text{salt} \= H\_g,\\ \\text{ikm} \= S\_{\\text{session},g})  
> 3. **Per-Lane Key Expansion:** For each direction (0x01 \= Client-to-Server, 0x02 \= Server-to-Client), lane (0x00 \= Control, 0x01 \= Metadata, 0x02 \= BulkPage), and 32-bit generation g, endpoints expand three outputs using a fixed **19-byte info block**:  
>    info\[0..11\]  \= "9P2000.aead" (11 bytes ASCII)  
>    info\[11\]     \= 0x00  
>    info\[12\]     \= direction     (0x01 C-\>S, 0x02 S-\>C)  
>    info\[13\]     \= purpose       (0x01 cipher\_key, 0x02 mac\_key, 0x03 nonce\_prefix)  
>    info\[14\]     \= lane          (0x00 Control, 0x01 Metadata, 0x02 BulkPage)  
>    info\[15..19\] \= generation\_le (u32 little-endian)

   * cipher\_key (purpose \= 0x01): 32 bytes.  
   * mac\_key (purpose \= 0x02): 32 bytes.  
   * nonce\_prefix (purpose \= 0x03): First 4 bytes of the 32-byte HKDF output (remaining 28 bytes scrubbed immediately).  
> 4. **96-Bit ChaCha20 Nonce Construction:** nonce\_prefix\[0..4\] \|\| seq\_nonce\_le\[0..8\]. Because each (direction, lane, generation) tuple derives an independent key and prefix, independent per-lane sequence counters starting at 0 never collide.  
> 5. **Teardown Zeroization:** All lane keys, staged keys, and PRKs **MUST** be deterministically scrubbed (ScrubBytes / Zeroizing) upon generation cutover or connection teardown—not on Tclunk.

## **4\. Multi-Hop Mesh Routing & Wire Framing**

### **4.1 Optional Mesh Overlay Routing Header (MeshRouteHeader)**

When 9P2000.aead runs over multi-hop peer-to-peer datagrams or roaming overlay links (/net/mesh\!\<NodeId\>), packets are prefixed with a 40-byte cleartext routing shim ahead of byte 0 of AeadHeader. Direct point-to-point TCP or VirtIO-vsock connections omit this shim unless negotiated.  
 0                   1                   2                   3  
 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+  
\|                      dst\_node (16 Bytes)                      \|  
\|           BLAKE3\_128("r9 mesh node id" \|\| pub\_dst)            \|  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+  
\|                      src\_node (16 Bytes)                      \|  
\|           BLAKE3\_128("r9 mesh node id" \|\| pub\_src)            \|  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+  
\|                      payload\_len\_le (4B)                      \|  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+  
\|       path\_epoch\_le (2B)      \|   lane (1B)   \| hop\_limit(1B) \|  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+

Intermediate r9 relays decrement hop\_limit (dropping at 0\) and forward based on dst\_node and lane without inspecting or decrypting the enclosed 9P2000.aead frame. Endpoints **MUST** treat MeshRouteHeader as untrusted routing hints.

**P2 BulkPage multipath route table (current).** When `FEAT_MULTIPATH` was negotiated, one authenticated `MeshPeer` owns a fixed-capacity `RouteTable` of at most `MAX_ROUTES = 4` authenticated `(address, port)` endpoints, shared by the client and server transport adapters (`devmnt`/`aead_loop` and `exportfs`). The outer 40-byte `MeshRouteHeader` remains an untrusted hint: the receiver rejects a truncated header, a `dst_node` other than its local node id, an `src_node` other than the authenticated peer node id, or a `payload_len_le` that disagrees with the datagram length, and the header alone never admits or moves an endpoint. Configured/control-plane seed endpoints may be installed through the route-table API, but a newly observed data-plane endpoint is admitted or rebound only after the enclosed frame passes the session's Stage 1 Header MAC and Stage 2 Payload MAC verification and existing peer/source validation; replayed, malformed, or MAC-failing datagrams never admit or move an endpoint. A new authenticated endpoint takes a free slot; when all four slots are occupied, only a `Failed` slot may be rebound, and healthy or degraded slots are never displaced. The local `route_epoch` (wrapping `u16`) advances on slot insertion/rebind, health transitions, and failovers; `MeshRouteHeader.path_epoch_le` is exclusively the truncated rekey generation (`Session::generation() as u16`) and never moves for endpoint movement, route health, or failover.

Each route tracks `Healthy`, `Degraded`, or `Failed` health from consecutive payload/timeout failures (one failure marks Degraded, three mark Failed, bounded at 255), bounded `sent`, `received`, `retransmit`, timeout-failure, payload-failure, degraded-transition, and failed-transition counters, last send/receive times, and a bounded smoothed RTT/variance/base-RTO estimate (`ROUTE_RTT_MAX_SAMPLE_MS = 60_000`; primed from the first transmission of retired frames). The table also bounds distinct stream/RPC affinity records at `ROUTE_AFFINITY_MAX = 256`. Health recovery to Healthy clears the consecutive-failure count. Metadata and Control traffic keep primary-route behavior; direct TCP and other non-mesh transports are unchanged by multipath.

### **4.2 Binary Wire Envelope (AeadHeader)**

Every 9P2000.aead frame begins with a 28-byte little-endian header (align \== 1), optional 8-byte-aligned ExtTLVs, and a mandatory **16-byte Keyed BLAKE3 Header MAC**, followed—when FrameFlags::HAS\_PAYLOAD is set—by the ChaCha20 ciphertext and a **32-byte Keyed BLAKE3 Payload MAC**:  
 0                   1                   2                   3  
 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+  
\|                          Size (4B)                            \| 0..4  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+  
\|   Type (1B)   \|           Tag (2B)            \|FrameFlags (1B)\| 4..8  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+  
\|                                                               \|  
\+                      FidHandle (8B)                           \+ 8..16  
\|                                                               \|  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+  
\|                                                               \|  
\+                       SeqNonce (8B)                           \+ 16..24  
\|                                                               \|  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+  
\|        ExtMask (2B)           \|       ExtTLVs Length (2B)     \| 24..28  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+  
\|              ExtTLVs Payload (0 or 8B-Multiple)               \| 28..28+ext\_len  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+  
\|                                                               \|  
\+                 Keyed BLAKE3 Header MAC (16B)                 \+ \+0..+16  
\|          (Covers \[0 .. 28 \+ ExtTLVs Length) under             \|  
\+                   domain "r9 hdr mac")                        \+  
\|                                                               \|  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+  
\|               Ciphertext Payload (Optional)                   \|  
\|       Exact bytes: parameters (0), data chunks (1 + 64*i)       \|
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+  
\|                                                               \|  
\+                Keyed BLAKE3 Payload MAC (32B)                 \+  
\|        (Present iff HAS\_PAYLOAD; covers \[0 .. Size \- 32\)      \|  
\+                  under domain "r9 pkt mac")                   \+  
\|                                                               \|  
\+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+

### **4.3 Envelope Field Definitions & Sentinels**

All multi-byte integers are little-endian:

> * **Size (\[0..4\], u32):** Total frame byte length from byte 0 of Size through the final MAC byte. Receivers **MUST** reject \\text{Size} \> \\min(\\text{negotiated\\\_msize}, 16\\text{ MiB}) or \\text{Size} \< \\text{min\\\_structural\\\_len} *before* allocating payload buffers.  
> * **Type (\[4\], u8):** Protocol opcode (Section 6.1). Opcode 106 is illegal and **MUST** be rejected.  
> * **Tag (\[5..7\], u16):** Request/response correlation identifier partitioned to prevent callback collisions:  
  * 0x0001..=0x7FFF: Client-initiated request tags.  
  * 0x8000..=0xFFFE: Server-initiated asynchronous callback tags (Tlease\_revoke).  
  * 0xFFFF (NOTAG): Reserved for Tversion/Rversion, Trekey/Rrekey, in-band re-key exchange frames, and—only when FEAT\_SACK\_NACK was negotiated—the feature-gated Tack/Rack exception (§6.1.2). 0x0000 is unused and invalid.
> * **FrameFlags (\[7\], u8):** Bitmask authenticated under the Header MAC. Unknown set bits (\!0x0F) or PAGE\_ALIGNED without HAS\_PAYLOAD **MUST** be rejected:  
  * 0x01 (`PAGE_ALIGNED`): Eligible for page-oriented handling (§6.2). This bit does not promise whole pages, authorize caching, identify the lane or establish the destination offset.
  * 0x02 (HAS\_PAYLOAD): Frame carries a non-empty ciphertext body and trailing 32-byte Payload MAC. When 0, the frame ends immediately after the 16-byte Header MAC.  
  * 0x04 (SOFT\_MOUNT): Indicates the caller mounted the target namespace with soft-partition semantics (MNT\_MESH\_SOFT); proxies and union tables fail fast rather than blocking on degraded routes.  
  * 0x08 (REKEY\_EXCHANGE): Marks sealed in-band re-key handshake traffic alongside NOTAG and AFID\_REKEY.  
> * **FidHandle (\[8..16\], \[u8; 8\]):** Server-assigned StatefulHandle (Section 5.1) or \[0u8; 8\] when stateless/unscoped.  
> * **SeqNonce (\[16..24\], u64):** Per-(direction, lane) packet sequence number. u64::MAX **MUST NEVER** be transmitted.  
> * **ExtMask (\[24..26\], u16) & ExtTLVs Length (\[26..28\], u16):** Presence bitmask and byte length (multiple of 8\) of ExtTLVs. (ExtMask \== 0\) **MUST** equal (ExtTLVs Length \== 0).  
> * **Inner 32-Bit FID Sentinels (for legacy-compatible message bodies):**  
  * AFID\_REKEY \= 0xFFFF\_FFFD: Reserved afid for in-band re-key exchanges.  
  * FID\_CURRENT \= 0xFFFF\_FFFE: Ephemeral active-handle register inside Tcompound.  
  * NOFID \= 0xFFFF\_FFFF: Null / unauthenticated FID sentinel.

**P1 feature-gated NOTAG exception (current).** When `FEAT_SACK_NACK` was negotiated, `Tack` (142) and `Rack` (143) are the only additional opcodes permitted to carry `NOTAG`. They travel on the Metadata lane with an all-zero `FidHandle`, an empty body with `HAS_PAYLOAD = 0`, and exactly one `EXT_SACK_NACK` record. Without the negotiated feature, header validation and session sealing refuse these opcodes; a legacy peer therefore sees no such frame.

### **4.4 Two-Stage Authentication & Transport Lane Semantics**

> 1. **Stage 1 (Pre-Allocation Header Verification):** Upon reading 28 \+ ExtTLVs Length \+ 16 bytes, the receiver checks Size against negotiated\_msize, checks SeqNonce against the lane's ReplayWindow without mutating state, and verifies the 16-byte truncated Keyed\_BLAKE3(mac\_key, "r9 hdr mac", packet\[0 .. 28 \+ ext\_len\]) in constant time. Only after Stage 1 succeeds may the kernel decode TLVs or stage UninitializedFrame DMA buffers.  
> 2. **Stage 2 (Payload Verification & Replay Commit):** If HAS\_PAYLOAD is set, the receiver verifies the 32-byte Keyed\_BLAKE3(mac\_key, "r9 pkt mac", packet\[0 .. Size \- 32\]) over the entire packet prior to the trailing MAC. Once verified, the receiver commits SeqNonce to ReplayWindow.  
> 3. **Lane Transport Modes:**  
   * **ReliableOrdered (TCP, VirtIO-vsock, and Control Lane 0):** SeqNonce **MUST** equal expected\_next\_seq. Any MAC failure or sequence mismatch immediately closes the connection and zeroizes all session keys.  
   * **DatagramSlidingWindow (Metadata Lane 1 and BulkPage Lane 2 over UDP/mesh):** Receivers maintain a 64-packet sliding replay window (\[highest\_seq \- 63, highest\_seq\]). Duplicate, ancient, or MAC-invalid datagrams are silently dropped *without* tearing down the session or advancing ReplayWindow, tolerating multi-hop packet loss, reordering, and unauthenticated packet injection on wireless links.

   **P1 transport acknowledgement semantics (current).** Transport ACK/NACK state is keyed by `(session, direction, generation, MeshLane::BulkPage, seq_nonce)`; `stream_id` is only a stream cursor key. A transport ACK means only that the receiver authenticated the frame and accepted it into transport receive state. It does not advance the VFS commit cursor, establish remote durability, prove pager reconstruction, or replace the lane ReplayWindow. Every BulkPage frame, including a zero-payload credit/control frame, participates in ACK tracking when `FEAT_SACK_NACK` was negotiated; `Tack`/`Rack` on Metadata are never themselves ACKed. A valid duplicate BulkPage frame is re-authenticated against the session keys and refreshes or schedules ACK state without redispatched delivery to the VFS, stream engine, pager, or application. Old-generation ACK information is ignored. The detailed rejection outcome still distinguishes a duplicate from other replay rejections; callers that use lossy feature-gated BulkPage ingress drop the duplicate after the ACK refresh.

### **4.5 Extension Bitmask (ExtMask) & 8-Byte Aligned TLVs**

Each TLV record uses the layout type\[1\] reserved\[1\] len\[2\] value\[len\] pad\[0..7\], where type is the bit index (0..=15), reserved **MUST** be 0, len is the unpadded value length, and zero-filled pad rounds each record to an 8-byte multiple. Records **MUST** appear in strictly ascending type order with no duplicates, matching the set bits of ExtMask.  
ExtMask is partitioned into two 8-bit zones for rolling mesh forward compatibility:

> * **Mandatory Zone (bits 0..=7, mask 0x00FF):** Known mask is 0x00FF. Any unknown set bit in 0x00FF **MUST** fail closed. Recognition of bit 6 does not enable it (§6.2.1). Bit 7 is the typed mandatory `EXT_LEASE_FENCE` record (§4.5.4); older peers fail closed on it, and a feature-negotiated peer requires `FEAT_BURST_FENCED_WRITES`.
> * **Advisory Zone (bits 8..=15, mask 0xFF00):** Bit 8 is the typed `EXT_SACK_NACK` record (§4.5.1) and bit 9 is the typed `EXT_PAGE_MANIFEST` record (§4.5.3). Unrecognized advisory records (bits 10..=15) **MUST** still pass Header MAC, ascending order, reserved \== 0, and zero-pad checks, after which the receiver skips align\_up\_8(4 \+ len) bytes cleanly.

| Bit | Constant | Mask | Value len | Wire Record | Semantics |
| :---- | :---- | :---- | :---- | :---- | :---- |
| 0 | EXT\_DEADLINE | 0x0001 | 8 | 16B | remaining\_budget\_ns: u64 relative hop budget. Each sender, exportfs proxy, or queue deducts local monotonic residence time (saturating\_sub); if 0, the request is cancelled immediately without cross-node wall-clock sync. |
| 1 | EXT\_CAP\_TOKEN | 0x0002 | 32 | 40B | 32-byte Keyed BLAKE3 user capability token minted during Tauth, enabling multi-user multiplexing over pooled node-to-node channels; validated in O(1) against a Roaring Bitmap revocation set. |
| 2 | EXT\_QID\_VOLATILITY | 0x0004 | 10 | 16B | Carried on Rwalk, Ropen, Rcreate: class\[1\] (0x20 Immutable, 0x40 Leased, 0x80 Volatile), lease\_generation\_le\[8\], granted\_mode\[1\] (0 None, 1 SharedRead, 2 ExclusiveWrite). class **MUST NEVER** overwrite Qid.qtype (QTEXCL/QTAPPEND/QTDIR). |
| 3 | EXT\_STREAM\_PRIO | 0x0008 | 4 | 8B | Packed u32: high 2 bits priority\_tier (0 Control, 1 Metadata, 2 Bulk), low 30 bits the current available byte window. Each advertisement replaces the previous window; never add them. |
| 4 | EXT\_OBINARY | 0x0010 | 0 | 8B | Negotiates aligned binary structs over synthetic kernel devices (/proc, \#G, /net) in place of ASCII text formatting. |
| 5 | EXT\_STATELESS\_CAP | 0x0020 | 36 | 40B | Carries a 36-byte StatelessCap (Section 5.2). When set, AeadHeader.FidHandle **MUST** be \[0u8; 8\]. |
| 6 | EXT\_BULK\_LAYOUT | 0x0040 | 10–24 | 16/24/32B | Explicit zero pages and optional independent LZ4 blocks on opted-in BulkPage streams (§6.2.1). |
| 7 | EXT\_LEASE\_FENCE | 0x0080 | 12 | 16B | P5A mandatory write-batch generation fence: `client_id_le[4]`, `lease_generation_le[8]` (§4.5.4; requires negotiated `FEAT_BURST_FENCED_WRITES`). |
| 8 | EXT\_SACK\_NACK | 0x0100 | 24 | 32B | P1 advisory BulkPage acknowledgement record: `cum_ack_seq_le[8]`, `sack_bitmap_le[8]`, `nack_seq_le[8]` (§4.5.1; applied only under negotiated `FEAT_SACK_NACK`). |
| 9 | EXT\_PAGE\_MANIFEST | 0x0200 | 32+36·N | 72–328B | P4A advisory page-integrity manifest: 32-byte header + 1..=8 36-byte entries (§4.5.3; requires negotiated `FEAT_PAGE_MANIFEST` and rides only `Rread`/`Rstream`). |

#### **4.5.1 EXT\_SACK\_NACK and msize accounting (P1, current)**

The advisory bit 8 value is exactly 24 little-endian bytes: `cum_ack_seq_le` at `0..8`, `sack_bitmap_le` at `8..16`, and `nack_seq_le` at `16..24`. With the 4-byte TLV header and 4 bytes of zero padding, the wire record is exactly 32 bytes. The record is a typed extension record, not an unknown advisory record: wrong value lengths, nonzero reserved/padding bytes, duplicate types, out-of-order records, and trailing bytes are rejected.

`cum_ack_seq == u64::MAX` means no contiguous frame has been acknowledged; `nack_seq == u64::MAX` means no NACK is asserted. Define `ack_floor` as 0 when `cum_ack_seq == u64::MAX`, otherwise `cum_ack_seq + 1` with checked/saturating arithmetic. SACK bit `k` (`0 <= k < 64`) names `ack_floor + k`; bits whose arithmetic overflows or would name the invalid ordinary sequence `u64::MAX` are zero. After the cumulative cursor advances as far as possible, bit 0 is clear. Cumulative retirement runs only when `cum_ack_seq != u64::MAX` and releases all retained sequences `<= cum_ack_seq`. SACK retirement uses `ack_floor` in both sentinel and ordinary cases and releases only named retained sequences. Retired retained frames are released immediately. ACK processing is monotonic: a regressive cumulative ACK cannot move the stored cursor backward or unretire a frame.

When `FEAT_SACK_NACK` was negotiated, sender admission checks the candidate BulkPage sequence before sealing: `next_seq != u64::MAX`, `next_seq >= ack_floor`, `next_seq - ack_floor < 48`, and the exact sealed packet length fits within the per-direction retained-byte budget. The default budget is 512 KiB (`DEFAULT_MAX_RETAINED_BYTES`); the hard ceiling is `48 * 32 KiB` (`MAX_RETAINED_BYTES_CEILING`). A configured budget above the ceiling is refused by configuration validation and clamped when a handshake builds the send state. Exhausting either the sequence-distance window or the retained-byte budget returns retryable backpressure (`SealError::Backpressure`) before a sequence number is assigned or sealed; it never bypasses the window or closes the session by itself.

The 32-byte padded `EXT_SACK_NACK` record is included in `Exts::encoded_len` and in `wire::data_capacity_with` accounting. Sessions with `FEAT_SACK_NACK` reserve the record from Rread/Tread data capacity in `devmnt`, `exportfs`, and the loop server, and reduce the `StreamEngine` budget by the record length. The same 24-byte value and 32-byte record accounting are mirrored in the `r9-9p` and `r9term-proto` codecs.

#### **4.5.2 Open-time EXT\_OBINARY producers (P3, current; Phase 19 OBIN-01 subset)**

`EXT_OBINARY` (bit 4, zero-length value) is an open-time request marker carried on `Topen`/`Tcreate` when a client wants the binary producer view for that open fid. It is latched per open, never renegotiated per read, and ASCII remains the default when the marker is absent. `devmnt` latches the format per fid on open/create and removes it on clunk/remove; the sealed and local-extended write adapters emit `EXT_OBINARY` only on `Topen`/`Tcreate` (not other opcodes). `exportfs` parses the marker on `Topen`/`Tcreate`, records the per-fid `OpenFormat`, calls `ExportVfs::open` at open time and `ExportVfs::read_with_format` on later reads, and drops the latch on attach/walk replacement, clunk, remove, and compound fid cleanup. `namec` propagates the open-mode binary latch (`O_BINARY = 1 << 30`, outside Plan 9 access bits) to `devproc` and `devras`. `r9-9p` mirrors per-fid open format state, the open/reply extension, and a versioned bounds-checked binary status codec. This P3 landing is the minimal open-time subset of roadmap Phase 19 `OBIN-01`; other general producers (`/net`, `#G`, telescope, and other synthetic devices) are not claimed current here.

Current binary producer rules:

* **`/dev/ras/events`:** binary view returns fixed 60-byte little-endian event records (same layout as the `Tfault_event` body; §6.3.7) in arrival order. Read offsets must be multiples of 60 and read buffer lengths must be multiples of 60; a partial record or unaligned offset is rejected. EOF at or beyond the queued count returns 0. The default ASCII view (`seq=... kind=... severity=... affected=... source=<hex> pid=... proc_gen=... timestamp_ns=... eta_ns=...` lines) is unchanged.
* **`/dev/ras/overflow`:** binary view returns one 8-byte little-endian `u64` overflow count. Offset must be 8-byte aligned; a read buffer shorter than 8 bytes is rejected as truncated; offsets at or beyond 8 return 0; repeated reads return the same persistent count. The default ASCII view (`<count>\n`) is unchanged. Binary opens of the device root directory or unknown files fail.
* **`/proc/<pid>/status`:** binary view returns the fixed 256-byte versioned record: magic `R9PSTAT1` (8 bytes), version `u16 = 1`, header length `u16 = 16`, record length `u32 = 256`, `pid u64`, `basepri u32`, `pri u32`, length fields for name/user/state, and fixed 64/32/32-byte regions. Decode checks magic, version 1, header/record lengths, and all field bounds. Reads require a 256-byte-aligned offset and at least a 256-byte buffer; a shorter buffer is rejected as truncated and offset `>= 256` returns EOF 0. ASCII `/proc/<pid>/status` is unchanged, and binary opens of directories, other `/proc` slots, and `migclone` are refused.

#### **4.5.3 EXT\_PAGE\_MANIFEST and msize accounting (P4A, current)**

The advisory bit 9 value is a 32-byte header followed by `N` 36-byte entries with `1 <= N <= 8`:

```text
Header:
 0      version = 1
 1      flags = 0
 2..6   authority_id_le
 6..14  qid_path_le
14..18  qid_vers_le
18..26  first_page_index_le
26..28  page_count_le = N
28..30  reserved = 0
30..32  header_len_le = 32
Entry i, at 32 + 36*i:
 0..4   valid_len_le             // 1..=4096
 4..36  page_blake3[32]
```

The value length MUST equal `32 + 36*N`; the wire record is the 4-byte TLV header plus that value rounded up to an 8-byte multiple, so `N = 1` is 72 bytes and the worst case `N = 8` is a 320-byte value and a 328-byte record (`LEN_PAGE_MANIFEST_MAX = 320`, `RECORD_PAGE_MANIFEST_WORST = 328`). `version`, `flags`, `reserved`, and `header_len` are exact, `first_page_index + N` is checked for overflow, and every `valid_len` is in `1..=4096`. Entries describe contiguous logical pages starting at `first_page_index`; `page_blake3[i] = BLAKE3(plaintext[..valid_len] || zeroes[valid_len..4096])` covers the exact 4 KiB representation committed to userspace, including a short page's canonical zero suffix. Wrong lengths, truncated or trailing bytes, nonzero reserved/padding bytes, duplicate or out-of-order records, and unknown mandatory bits are rejected. Bit 9 is a typed advisory record (not a skippable unknown record); unassigned advisory bits 10..=15 are still structurally validated and skipped, reporting their mask in `skipped_advisory_mask`. A frame carrying `EXT_PAGE_MANIFEST` requires negotiated `FEAT_PAGE_MANIFEST` and only `Rread`/`Rstream` opcodes carry it; `port`/`r9-9p` encoders and decoders mirror the same layout.

The worst-case padded 328-byte record is included in `Exts::encoded_len`, in `wire::data_capacity_with` when a manifest is present, and in `wire::data_capacity_with_manifest`, which reserves the worst-case record whenever `FEAT_PAGE_MANIFEST` was negotiated. `devmnt`, `exportfs`, and the loop server keep the manifest-enabled read capacity within negotiated `msize`, reserve the SACK record when `FEAT_SACK_NACK` is also active, and cap a manifest-eligible `Tread` request at eight pages (32 KiB) so one response fits one manifest. The `r9-9p` codec mirrors the 320/328-byte constants and `EXT_HEADER_RESERVE`.

#### **4.5.4 EXT\_LEASE\_FENCE and msize accounting (P5A, current)**

The mandatory bit 7 value is exactly 12 little-endian bytes: `client_id_le[4]` at `0..4` and `lease_generation_le[8]` at `4..12`. With the 4-byte TLV header and 4 bytes of zero padding, the wire record is exactly 16 bytes (`RECORD_LEASE_FENCE = 16`), included in `Exts::encoded_len`, `wire::data_capacity_with`, and `wire::data_capacity_for_features`, which reserves the fence on `Twrite`/`Tstream` when `FEAT_BURST_FENCED_WRITES` was negotiated. Wrong lengths, reserved/padding bytes, duplicate or out-of-order records, and trailing bytes are rejected. Bit 7 is a known mandatory bit in this revision (`EXT_KNOWN = 0x00FF`); older peers that do not know mandatory bit 7 fail closed on it. A new header check also refuses `EXT_LEASE_FENCE` unless `FEAT_BURST_FENCED_WRITES` was negotiated; feature gating is explicit mount/server policy and the default policies/`IMPLEMENTED_FEATURES` remain zero. The `r9-9p` codec mirrors the 12-byte value, 16-byte record, and fence validation rules.

Every fenced burst-drained write path (`Twrite` or `Tstream` data batch) carries bit 7 with the sender's bound pooled `client_id` and current lease generation. The server binds `client_id` to the authenticated pooled-client context (and per-fid owner) rather than trusting an arbitrary asserted identity: a nonzero mismatched client/owner is rejected as permission denied (`Eperm` equivalent), a generation below the current lease generation is rejected as stale (`Estale` equivalent, `"stale"`), a generation above current is rejected as invalid (`"invalid lease generation"`), a fenced/mismatched owner or a write without exclusive mode is rejected as permission denied, and a missing fence under the negotiated feature is rejected (`lease fence required`). The client fills the fence from its bound client id and fid lease generation; synchronous writes remain ordinary synchronous writes once the fence validates.

## **5\. Hybrid File Handle Architecture**

9P2000.aead distinguishes mutable/stateful descriptors from immutable content-addressed objects so read-only cluster and mesh workloads allocate zero server FID memory.

### **5.1 Server-Assigned StatefulHandle (Generational Slab)**

For mutable files, active leases, pipes (\#\|), and synthetic devices, the server allocates a 64-byte cache-line-aligned slot in its sharded Boehm seqlock generational slab (ds/src/slab.rs wrapped by port/src/fid.rs) and returns an 8-byte StatefulHandle:  
\#\[repr(C)\]  
\#\[derive(Copy, Clone, Debug, Eq, PartialEq)\]  
pub struct StatefulHandle {  
    pub slot\_idx: u16, // 0..2: Slot index within shard (little-endian)  
    pub gen: u16,      // 2..4: Non-zero seqlock generation (1..=65535, wraps 65535 \-\> 1\)  
    pub shard\_id: u8,  // 4:    Shard index (CPU-local with round-robin spillover)  
    pub flags: u8,     // 5:    Handle mode / lease hint flags  
    pub epoch: u16,    // 6..8: Server reboot recovery epoch (little-endian)  
}

> * **Non-Zero Discriminator:** gen starts at 1 and wraps 65535 \-\> 1; gen \== 0 **MUST** be rejected on decode. Consequently, a valid StatefulHandle is never \[0u8; 8\], making \[0u8; 8\] in AeadHeader.FidHandle an unambiguous discriminator for stateless or handle-free messages.  
> * **Single-Cache-Line Lock-Free Resolution:** Resolving a StatefulHandle indexes shards\[shard\_id\].slots\[slot\_idx\] in a single cache-line read with zero locks, verifying OCCUPIED, gen, epoch, and owning client\_id. Tclunk scrubs the slot payload words and increments gen under a shard-local writer lock governing the free list and Roaring active/reclaimed bitmaps.

### **5.2 Volume-Scoped 128-Bit StatelessCap**

For Immutable (0x20) objects (Venti blocks, read-only /bin images, content-addressed mesh snapshots), the server allocates zero FID state and emits a 36-byte StatelessCap inside EXT\_STATELESS\_CAP (4B TLV header \+ 36B \= 40B exact):  
\#\[repr(C)\]  
\#\[derive(Copy, Clone, Debug, Eq, PartialEq)\]  
pub struct StatelessCap {  
    pub qid\_path\_le: \[u8; 8\],     // 0..8:   Content-addressed unique path  
    pub qid\_vers\_le: \[u8; 4\],     // 8..12:  Resource version  
    pub qid\_type: u8,             // 12:     Plan 9 qtype  
    pub mode: u8,                 // 13:     Authorized open mode  
    pub epoch\_le: \[u8; 2\],        // 14..16: Issuing table epoch  
    pub authority\_id\_le: \[u8; 4\], // 16..20: Per-volume HKDF key / principal scope ID  
    pub mac\_tag: \[u8; 16\],        // 20..36: 128-bit truncated Keyed BLAKE3 tag  
}

mac\_tag is the first 16 bytes of Keyed\_BLAKE3(volume\_secret, "r9 stateless cap", bytes\[0..20\]), where volume\_secret is derived per storage volume (authority\_id) via HKDF so compromising an edge volume never exposes unrelated domains. Any server or authorized mesh cache holding volume\_secret at \\text{current\\\_epoch} \\le \\text{cap.epoch} verifies the token in O(1). Clients with MNT\_MESH\_SOFT **MAY** fetch content-addressed 4 KB pages from neighboring mesh peers' ds/tpht page caches and verify content hashes locally before committing frames.

#### **5.2.1 Authority-bound page manifest capability (P4A, current)**

Fault-time page verification is opt-in through an explicit authority capability, not inferred from volatility: `ExportVfs::page_manifest_capability()` returns an authority implementing `PageManifestCapability` (`manifest_authority_id` and `authoritative_page_len(qid, page_index)`), and the default is `None`. Mutable/default `SimpleVfs` does not implement this capability, so `Immutable` volatility alone does not establish content addressing or authorize verification. `canonical_page_manifest` returns no manifest when a response is ineligible or when the returned chunk length disagrees with the authority's authoritative page length (a transient short read is not treated as an authoritative short page). `validate_response_manifest` independently rechecks authority, `qid_path`, `qid_vers`, `first_page_index`, entry count, `valid_len`, authoritative length, and canonical digest against the object and response bytes before a reply is sealed. A mount requiring manifest integrity (`PageManifestExpectation::require_manifest`) refuses unmanifested lazy pager staging; using the ordinary authenticated byte path does not retain ciphertext for later fault-time decryption, and initial refetch uses the authoritative server rather than neighboring caches. Sparse-zero, LZ4, and migration paths are unchanged and outside P4A scope.

## **6\. Protocol Message Set & Operations**

### **6.1 Complete Opcode Registry**

| Req (u8) | Request | Resp (u8) | Response | Default Lane | Architectural Role |
| :---- | :---- | :---- | :---- | :---- | :---- |
| 100 | Tversion | 101 | Rversion | Control | Negotiates "9P2000.aead", msize, server\_epoch, and supported ExtMask |
| 102 | Tauth | 103 | Rauth | Control | Opens factotum Noise\_IKpsk2 handshake context |
| 104 | Tattach | 105 | Rattach | Metadata | Attaches root namespace; returns root StatefulHandle |
| — | *(106 illegal)* | 107 | Rerror | *(matching)* | Returns UTF-8 error string for failed Tag |
| 108 | Tflush | 109 | Rflush | Control | Aborts in-flight oldtag across lanes |
| 110 | Twalk | 111 | Rwalk | Metadata | Walks path elements; mints new StatefulHandle or EXT\_STATELESS\_CAP |
| 112 | Topen | 113 | Ropen | Metadata | Opens handle for I/O; emits EXT\_QID\_VOLATILITY lease grant |
| 114 | Tcreate | 115 | Rcreate | Metadata | Creates and opens entry; returns minted StatefulHandle |
| 116 | Tread | 117 | Rread | Metadata / BulkPage | Reads data; a short reply is valid even for a page-sized request |
| 118 | Twrite | 119 | Rwrite | Metadata / BulkPage | Writes data (WriteParamBlock \+ payload) |
| 120 | Tclunk | 121 | Rclunk | Metadata | Releases StatefulHandle slot and scrubs slab entry |
| 122 | Tremove | 123 | Rremove | Metadata | Unlinks entry and clunks handle |
| 124 | Tstat | 125 | Rstat | Metadata | Queries metadata attributes |
| 126 | Twstat | 127 | Rwstat | Metadata | Mutates metadata attributes |
| **130** | **Tcompound** | **131** | **Rcompound** | Metadata | Prefix-atomic multi-operation pipeline |
| **132** | **Tstream** | **133** | **Rstream** | BulkPage | Bidirectional credit-controlled bulk streaming |
| **134** | **Tlease\_revoke** | **135** | **Rlease\_ack** | Control | Server-to-client cache lease revocation (Tag in 0x8000..=0xFFFE) |
| **136** | **Treclaim** | **137** | **Rreclaim** | Control | Post-failover StatefulHandle recovery |
| **138** | **Trekey** | **139** | **Rrekey** | Control | Coordinated multi-lane key generation cutover (Tag \= NOTAG); P1 adds kind `REKEY_CANCEL = 3` |
| **140** | **Tfault\_event** | **141** | **Rfault\_ack** | Control | P3 RAS callback pair: server callback tag `0x8000..=0xFFFE`, all-zero `FidHandle`, exact 60-byte event / 9-byte ack bodies, feature-gated by `FEAT_RAS_CALLBACKS` (current only when negotiated) |
| **142** | **Tack** | **143** | **Rack** | Metadata | P1 standalone BulkPage transport ACK/NACK; feature-gated NOTAG, zero handle, empty body, `EXT_SACK_NACK` (current only with negotiated `FEAT_SACK_NACK`) |
| **144** | **Tsync** | **145** | **Rsync** | Metadata | P5A feature-gated whole-FID durable sync; body `lease_generation_le[8]`, empty reply, ordinary client request tag and matching response tag (current only with negotiated `FEAT_BURST_FENCED_WRITES`) |

#### **6.1.1 Version Tails and Feature-Mask Registry (P0)**

**Locked optional tails, current in P0.** Tversion and Rversion retain their existing fields and accept optional little-endian tails after version\[string\]:

```text
Tversion: msize[4] version[string] [feature_mask_le[4]]
Rversion: msize[4] version[string] [server_epoch_le[2] [feature_mask_le[4]]]
```

The accepted trailing lengths after version\[string\] are:

| Message | Legacy / epoch-only | Feature-aware |
|---|---:|---:|
| Tversion | 0 | 4 (feature\_mask\_le\[4\]) |
| Rversion | 0 or 2 (server\_epoch\_le\[2\]) | 6 (server\_epoch\_le\[2\] + feature\_mask\_le\[4\]) |

Any other trailing length MUST be rejected as malformed. A missing mask means zero. The negotiated mask is the server's answer client\_mask & server\_mask & dependency\_closure(client\_mask & server\_mask); it MUST be a subset of the client offer. Unknown bits are ignored through intersection and MUST NOT be enabled by either peer.

The feature-bit registry is bits 0..5:

| Bit | Name | Meaning |
|---:|---|---|
| 0 | FEAT\_DATAGRAM\_WINDOW | Datagram sliding-window Metadata/BulkPage semantics |
| 1 | FEAT\_SACK\_NACK | Reliable BulkPage ACK/NACK and retransmission |
| 2 | FEAT\_MULTIPATH | BulkPage route affinity and same-session failover |
| 3 | FEAT\_RAS\_CALLBACKS | RAS callback subscriptions |
| 4 | FEAT\_PAGE\_MANIFEST | Authority-bound per-response page digest manifests |
| 5 | FEAT\_BURST\_FENCED\_WRITES | Generation-fenced burst writes and durable Tsync |

Dependencies are normative:

```text
FEAT_SACK_NACK => FEAT_DATAGRAM_WINDOW
FEAT_MULTIPATH => FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK
```

Dependency closure clears a dependent bit when its prerequisites are absent.

**Legacy handling and downgrade policy.** A new server receiving a legacy Tversion treats the offer as zero. A new client receiving a legacy Rversion treats the negotiated mask as zero. Because an old server can reject the new Tversion tail, a new client MAY reconnect once without the tail and continue with all features disabled. Mount policy MUST be able to require selected features so an active downgrade cannot silently disable a required guarantee; when a required bit is absent from the negotiated mask, the mount MUST fail closed.

**P0 status and transcript.** Unsupported feature bits are disabled in P0: the current build advertises IMPLEMENTED\_FEATURES \= 0, every mask defaults to zero, and a peer MUST NOT emit a feature-specific opcode or TLV unless the corresponding feature was negotiated. The complete version frames, including optional tails, MUST be absorbed into the authenticated handshake transcript. Later feature bits and their extensions land only with their implementing phases as recorded in Appendix A.3; the feature-specific opcodes and TLVs for P1, P3, P4A, and P5A are current only when their corresponding feature was negotiated, P5B local burst semantics additionally require explicit programmatic mount policy/attachment under `FEAT_BURST_FENCED_WRITES`, while `IMPLEMENTED_FEATURES` and default policies remain zero.

#### **6.1.2 Standalone BulkPage ACK opcodes (P1, current)**

`Tack` (142) and `Rack` (143) are current only when `FEAT_SACK_NACK` was negotiated. They travel on the Metadata lane, carry `NOTAG`, an all-zero `FidHandle`, an empty body with `HAS_PAYLOAD = 0`, and exactly one 32-byte `EXT_SACK_NACK` record (24-byte value). A standalone ACK frame with no other extensions is exactly 76 bytes: 28-byte header + 32-byte TLV record + 16-byte Header MAC. They use Metadata's independent datagram replay sequence and are never retransmitted as reliable BulkPage data, never enter BulkPage ACK tracking, and never themselves trigger an acknowledgement. A `Tack`/`Rack` received while `FEAT_SACK_NACK` is clear, on another lane, with a nonzero handle, with a payload, without `EXT_SACK_NACK`, or with any extension other than exactly `EXT_SACK_NACK` is refused.

#### **6.1.3 RAS callback opcodes (P3, current)**

`Tfault_event` (140) and `Rfault_ack` (141) are current only when `FEAT_RAS_CALLBACKS` was negotiated; they travel on the Control lane with a server callback tag in `0x8000..=0xFFFE`, the same tag in the acknowledgement, an all-zero `FidHandle`, and no extension TLVs (`ext_mask = 0`, `ext_len = 0`). `Tfault_event` carries the exact 60-byte encrypted event body and `Rfault_ack` carries the exact 9-byte acknowledgement body defined in §6.3.7. The byte-exact sealed `Tfault_event` frame is 136 bytes (28-byte header + 16-byte Header MAC + 60-byte body + 32-byte Payload MAC); the byte-exact sealed `Rfault_ack` frame is 85 bytes (28 + 16 + 9 + 32). Emission and callback dispatch are feature-gated on `FEAT_RAS_CALLBACKS`; the default policy and `IMPLEMENTED_FEATURES` remain zero, so legacy sessions exchange no RAS callback frames unless explicitly negotiated. Structural header checks enforce the callback tag range and all-zero handle; server-side dispatch rejects `Tfault_event` sent from a client and rejects RAS frames without negotiated `FEAT_RAS_CALLBACKS`.

#### **6.1.4 Durable sync opcodes (P5A, current)**

`Tsync` (144) and `Rsync` (145) are current only when `FEAT_BURST_FENCED_WRITES` was negotiated; they travel on the Metadata lane and use ordinary client request tags (`0x0001..=0x7FFF`, not `NOTAG`) with the matching response tag. `Tsync` carries the exact 8-byte body `lease_generation_le[8]`; `Rsync` carries an empty body. Wrong lengths/trailing bytes, `NOTAG`, non-client tags, or either opcode without the negotiated feature are refused by the header/body checks. The server resolves the authenticated handle and owner, validates `client_id`/generation against the lease fence table, invokes `ExportVfs::sync`, and emits `Rsync` only after that hook returns success; any validation or hook failure returns `Rerror` and never `Rsync`. The default `ExportVfs::sync` returns `exportfs: sync unsupported`, an honest failure. `r9-9p` mirrors the opcode pair, exact bodies, ordinary-tag/feature gating, and validation hooks. The loop server and `exportfs` route the pair on Metadata.

### **6.2 Exact-length data and receiver-local alignment**

**WIRE-COMPACT, adopted 2026-12-17.** Supersedes Phase 4 D-09's padded data area. Send exactly the operation's useful bytes. The eight-byte TLV record alignment in §4 is unchanged. Metadata and control bodies without a separate data field start at counter 0, with `PAGE_ALIGNED` clear. The existing handle rules for Rattach, Rwalk and Rcreate are unchanged.

| Opcode | Parameter block (little-endian) | Bytes before data |
|---|---|---:|
| 117 `Rread` | `count[4]` | 4 |
| 118 `Twrite` | `fid[4] offset[8] count[4]` | 16 |
| 132 `Tstream` | `fid_handle[8] stream_id[4] offset[8] count[4] flags[2] reserved_zero[2]` | 28 |
| 133 `Rstream` | `stream_id[4] chunk_seq[8] count[4]` | 16 |

In the default raw format, the bytes after the parameter block for a transfer carrying data MUST equal `count`, including meaningful trailing zeros. Reject any surplus or shortage. A stream read request carries a requested count and no data; control operations carry no file data. Validate this distinction against the stream operation and state. `HAS_PAYLOAD` still denotes a nonempty **body**, including parameter-only messages. `PAGE_ALIGNED` denotes nonempty page-chunk data eligible for local staging; clear it for volatile I/O and parameter-only messages. It never selects a different cipher layout.

For all four opcodes the parameter block begins at ChaCha20 counter 0. Split the data starting immediately after it into chunks of **at most 4096** bytes. Chunk `i` starts at counter `1 + 64*i` relative to this packet, even on the byte-oriented path. A short last chunk uses only its actual length. There is no authentication, encryption or transmission of a fictitious suffix. `Size = 28 + ext_len + 16 + params_len + data_bytes + 32` for these opcodes. Check negotiated `msize` before sending; bound or split the operation using its true overhead. Leave the header and payload MAC coverage, sequence space and lane ordering intact.

#### **6.2.1 Optional bulk layout (WC-5/6)**

Each new session starts in raw mode. Both authenticated endpoints MUST explicitly select sparse or sparse + LZ4 before use. Rekey preserves the selection; a replacement session requires fresh opt-in. Never infer support from incoming frames. Raw mode rejects any layout; sparse-only mode rejects the LZ4 flag. Layouts disclose zero positions and block lengths. LZ4 requires a dedicated, non-sensitive, single-principal session. A token-bearing stream disables LZ4 for the session.

Only nonvolatile BulkPage `Tstream` DATA writes and `Rstream` data replies qualify. The little-endian TLV value is `version:u8=1 | flags:u8 | chunks:u16 | logical_bytes:u32 | stored_len:u16[chunks]`. Require 1–32,768 logical bytes matching `count` and `ceil(count / 4096)` chunks. For a full chunk, 0 means **write 4096 zeros**, 4096 means raw, and 1–4095 means an independent LZ4 block expanding to exactly 4096 bytes. A short final chunk is always raw. Flags MUST equal the union of the representations used (zero = 1, LZ4 = 2). Require strict savings including the padded TLV; otherwise send raw.

Both the raw frame without the layout and the encoded frame MUST fit `msize`. `Size` and MACs cover the transmitted representation: after the parameter block, send exactly the sum of the stored lengths, in order. Retain counter `1 + 64*i` by **logical** chunk index. Set `PAGE_ALIGNED` even for an all-zero layout. Authenticate the complete packet before expansion. Charge credits and advance committed cursors in logical bytes. This format does not apply to pager reads or deferred decryption.

#### **6.2.2 Page manifest eligibility and request binding (P4A, current)**

`EXT_PAGE_MANIFEST` is eligible only on non-empty page-aligned `Rread` or `Rstream` replies covering at most eight pages, with the request offset page-aligned and the response length within the requested count (`page_manifest_eligible`). The manifest's `authority_id`, `qid_path`, `qid_vers`, `first_page_index`, page count, and per-page `valid_len` are bound to the authenticated request, handle/object identity, and file offset; a mismatch rejects the response (`manifest identity mismatch`, `manifest file offset/page index mismatch`, `manifest page count mismatch`, or `manifest valid_len mismatch`) rather than staging a partial authority. On ingress, manifest-validated staging additionally requires the authenticated `PageManifestExpectation` (authority, QID, version, first page index, requested count, recovery handle, aligned file offset); a manifest without request binding or a required manifest on an unmanifested response is refused. A short response qualifies only when its `valid_len` matches the authority's authoritative page length; transient short reads do not acquire a manifest and are never staged as an authoritative zero suffix. A 4 KiB page's canonical digest covers the valid plaintext prefix followed by zeroes for the suffix (`BLAKE3(plaintext[..valid_len] || zeroes[valid_len..4096])`). Manifest generation is active only when `FEAT_PAGE_MANIFEST` was negotiated and the VFS opts in; `r9-9p` mirrors the new manifest TLV codec, and other userland pager behavior is unchanged.

### **6.3 Semantics of Extended Message Pairs**

#### **6.3.1 Tcompound / Rcompound (130 / 131\)**

Collapses dependent operations (Walk \-\> Open \-\> Read \-\> Clunk) into a single RTT using an ephemeral server-side FID\_CURRENT (0xFFFF\_FFFE) register updated by each handle-producing step.

> * **Prefix Execution Contract:** Because synthetic Plan 9 devices (/net/tcp/clone, pipes) have non-reversible open/read side effects, Tcompound enforces NFSv4-style prefix semantics rather than promising kernel-wide rollback: a compound stream **MAY** contain arbitrary non-mutating prefix ops (Twalk, Tstat) followed by **at most one state-mutating op** (Topen, Tcreate, Twrite, Tremove, Twstat), plus optional Tread and Tclunk on FID\_CURRENT. Evaluation halts on the first error and returns num\_completed alongside completed prefix results.

#### **6.3.2 Tstream / Rstream (132 / 133\)**

Provides bidirectional sliding-window bulk transfers over BulkPage using the Tstream flags (OPEN_READ = 0x01, OPEN_WRITE = 0x02, DATA = 0x04, CREDIT = 0x08, FIN = 0x10) and `EXT_STREAM_PRIO` byte credits. Charge actual data bytes only. Resume from the last committed byte cursor, including a short tail; never advance a cursor by rounding to the next page.

The sender MUST bound each batch by the remaining request, advertised credit and negotiated `msize` after accounting for both request and reply overhead. A missing credit update cannot renew a previously consumed grant. A short write commits only the acknowledged prefix. The r9 implementation caps a bulk batch at eight pages, falling to one when higher-priority traffic is queued. This scheduling limit does not change the wire format.

**P2 BulkPage multipath scheduling and failover (current).** Multipath is active only when `FEAT_MULTIPATH` (and its prerequisite bits) was negotiated, and only for the `BulkPage` lane. Affinity is keyed by `stream_id` for `Tstream`/`Rstream` frames and by the RPC tag for other BulkPage frames (`AffinityKey::Stream` / `AffinityKey::Rpc`). A new independent stream/RPC acquires the next healthy route round-robin; an existing healthy affinity keeps its route; a degraded or failed affinity fails over to a healthy alternate and records the new affinity. The scheduler never round-robins individual frames within a stream. Each stream/RPC key has at most one unacknowledged data frame, including during and after failover: a second frame for the same key is refused with `StreamBusy` (`RouteSealError::StreamBusy` / `ReliabilityError::StreamBusy`) before a sequence number is assigned or the frame is sealed. The tracker is bounded (`STREAM_OUTSTANDING_MAX = 256`) and retires entries as their sequences retire or reconcile away.

Timeout and NACK retransmissions replay the exact retained sealed inner packet byte-for-byte (the outer route shim is not retained) and may be rebound to a healthy alternate route with a fresh outer shim. Every route shares the session's global P1 send state: the 48-frame sequence-distance window, `next_seq >= ack_floor`, the retained-byte budget (512 KiB default, hard `48 * 32 KiB` ceiling), and the per-direction/lane/generation replay window apply across all routes; route admission never bypasses or resets them. Route health is integrated with existing soft-mount/union layer degradation and mesh replica health without conflating same-session route failover with full session renegotiation or reclaim. The current phase deliberately provides no metadata multipath, no reliable-ordered TCP multipath, no multiple outstanding frames per stream/RPC, no same-stream multi-route reorder buffer (the stream engine still requires exact committed offsets), and no latency-weighted scheduling.

#### **6.3.3 Tlease\_revoke / Rlease\_ack (134 / 135\)**

Server-initiated callback emitted on Control with a server callback tag (0x8000..=0xFFFE). Its exact body is qid\_path\[8\], lease\_gen\[8\], target\_mode\[1\], num\_blocks\_le\[4\], followed by `num_blocks` block-range entries of 8 bytes each, in wire order start\_le\[4\] followed by end\_le\[4\] (each affected 4 KB range). The remaining block-range bytes MUST equal checked `num_blocks * 8`; a checked-arithmetic overflow, a truncated range list, or trailing bytes MUST be rejected. The decoder enforces this exact length while preserving valid existing frames.

Rlease\_ack carries qid\_path\[8\], lease\_gen\[8\], and client\_status\[1\]. Current producers emit status 0 (`LEASE_ACK_ACCEPTED`); any other status is invalid and is rejected without mutating lease state. P0 correlates pending callbacks by tag and kind and validates lease acknowledgements against the pending QID and generation.

**P5A exclusive grants, revocation/downgrade, dirty ranges, and validated ACKs (current).** When the lease broker is installed, `exportfs` requests shared read or exclusive write access for `Topen`/`Tcreate`: a conflicting shared reader set produces a writer revoke plan (`target_mode = 2`) and a conflicting exclusive owner produces a downgrade revoke plan (`target_mode = 1`) to shared read. A successful grant carries a nonzero `lease_generation` and `granted_mode` (`0` None, `1` SharedRead, `2` ExclusiveWrite) in the reply's `EXT_QID_VOLATILITY`; `devmnt` records the class, generation, mode, and owner per fid from that record and uses the generation for fenced writes and `Tsync`. The server records per-fid owner/generation/mode alongside the lease table.

The lease table tracks complete dirty byte ranges in a bounded merging `DirtyRangeSet` (up to `MAX_DIRTY_RANGES = 1024` disjoint ranges; overlap/adjacent ranges coalesce; legacy 64-bit block summaries derive from the range set) and the client `LeaseCache` tracks leased dirty ranges with `quiesce_writes`/`resume_writes` and snapshot/intersection/remove operations so a revoke barrier stops new dirty marks while taking a complete dirty snapshot. The server table also validates `Rlease_ack` by pending callback tag/kind, QID, generation, and status (`validate_revoke_ack`): an unknown tag or kind mismatch never retires the pending callback, a QID/generation mismatch leaves it pending, status other than 0 is invalid, an ACK from a client not in the pending target set (including a duplicate after removal) is a conflict, and a mismatched generation is stale. The client sets its pending lease callback and drains dirty ranges plus a successful `Tsync` before emitting `Rlease_ack` status 0 for a fenced session; on barrier failure it never emits a false success `Rlease_ack` and retains its sticky writeback error and dirty state. `r9-9p` checks the ACK status and invokes its handler `lease_acked` hook with tag/QID/generation/status correlation.

> * **Per-Client Pooled Fencing:** If Rlease\_ack does not arrive within LEASE\_ACK\_TIMEOUT (default: 5 seconds, `LEASE_ACK_TIMEOUT_MS = 5000`), the server bumps the resource's lease\_generation, fences **only the unresponsive client\_id's lease table state**—preserving the shared node-to-node transport connection for all other pooled users and processes—and unblocks the requester at the new generation. A late ACK after the timeout cannot mutate the granted lease; a late write under the old generation is stale and the fenced client is rejected. The client side of the five-second revoke window never acknowledges success after a failed drain/`Tsync` barrier; the server fences the stale generation.

#### **6.3.4 Treclaim / Rreclaim (136 / 137\)**

After a server restart (advertised via an incremented server\_epoch in Rversion), clients replay active StatefulHandle descriptors alongside EXT\_CAP\_TOKEN within a configurable grace window (default: 30 seconds). Restored slots populate reclaimed\_fids; when the grace window closes, \\text{active\\\_fids} \\setminus \\text{reclaimed\\\_fids} are swept and scrubbed in bulk.

#### **6.3.5 In-Band Re-Keying & Trekey / Rrekey (138 / 139\)**

When any lane's next\_seq reaches REKEY\_AFTER\_PACKETS (2^{48}, configurable lower in gates), either peer initiates a fresh Noise\_IKpsk2 exchange inside the sealed channel:

> 1. **Exchange Framing:** In-band Tauth, Rauth, Twrite, Rwrite, Tread, and Rread carry Tag \= NOTAG (0xFFFF), FrameFlags::REKEY\_EXCHANGE, and afid \= AFID\_REKEY (0xFFFF\_FFFD). Any unexpected NOTAG opcode closes the connection fail-closed.  
> 2. **Chained Transcript (H\_{g+1}):** Unkeyed BLAKE3 over H\_g (32 bytes) followed by each exchange message re-framed in unpadded standard 9P2000 form (size\[4\] type\[1\] tag\[2\] body\[...\]). Neither Trekey/Rrekey nor concurrent ordinary traffic is hashed.  
> 3. **Coordinated Multi-Lane Cutover:** Body format is kind\[1\] generation\_le\[4\] confirm\[32\] (REQUEST \= 0, MARKER \= 1, ACK \= 2). On ReliableOrdered transports, the sender emits Trekey(MARKER) as its final packet under generation g on Control, resets next\_seq \= 0 across all three lanes under generation g \+ 1, and sets MeshRouteHeader.path\_epoch\_le \= (g \+ 1\) as u16 (on datagram meshes, draining in-flight Metadata/BulkPage slots first).  
> 4. **Key Confirmation & Timeout:** Upon Trekey(MARKER), the receiver switches all three RX lanes to g \+ 1, scrubs generation g RX keys, and replies with Rrekey(ACK) carrying confirm \= Keyed\_BLAKE3(new\_control\_mac\_key, "r9 rekey ack", (g \+ 1).to\_le\_bytes()). The initiator scrubs generation g TX keys upon verifying confirm, or closes and zeroizes the entire session if ACK misses REKEY\_ACK\_TIMEOUT\_MS (5,000 ms).

**P1 reliability drain and cancellation (current).** When `FEAT_SACK_NACK` was negotiated, rekey draining is per send direction and covers both client-to-server and server-to-client BulkPage traffic. Before an endpoint emits its own `Trekey(MARKER)` or `Rrekey(MARKER)`, it pauses new BulkPage sends in that send direction and waits up to `REKEY_DRAIN_TIMEOUT_MS` (5,000 ms) for all retained generation-`g` frames in that direction to retire. The marker path refuses to switch keys while retained generation-`g` frames remain. A direction that has already cut over to `g + 1` does not resume generation `g` while the opposite direction completes its own drain.

The rekey body kind byte now includes `REKEY_CANCEL = 3`: `kind[1]`, `generation_le[4] = g + 1` naming the cancelled candidate, and `confirm[32] = 0`. Cancellation is valid in either control direction (`Trekey` client-to-server or `Rrekey` server-to-client), is session-wide, and is honoured only before any direction has cut over: neither endpoint has sent or accepted a MARKER for the candidate, both candidate pending key slots are still present, and the local send-lane counters can resume generation `g` below their hard ceilings. On a valid cancel both peers zeroize and discard the candidate `g + 1` keys, restore generation `g` and the previous transcript, keep unacknowledged generation-`g` retained frames, and resume the generation-`g` sequence space without silently abandoning application data.

The state machine fails closed—zeroizes keys and closes the session—if MARKER and CANCEL cross (a CANCEL after this endpoint sent a MARKER, or a MARKER for an already-cancelled candidate), if a CANCEL arrives after either direction cut over, if a CANCEL names the wrong candidate/generation, carries a nonzero confirm, or arrives without both pending candidate slots, or if resumption cannot stay below the hard sequence ceiling. All `Trekey`/`Rrekey` control frames continue to require `NOTAG`.

#### **6.3.6 Reliable BulkPage transport state machine (P1, current)**

This state machine is active only when `FEAT_SACK_NACK` was negotiated. Legacy sessions keep the old path: no retained frames, no ACK/NACK TLV, no standalone ACK opcodes, and no reliability-driven retransmission timers. ACK/NACK state is keyed by the full transport identity `(session, direction, generation, MeshLane::BulkPage, seq_nonce)`; `stream_id` is used only for stream cursor accounting. The direction is the acknowledged BulkPage data direction, opposite a standalone ACK's Metadata send direction; generation is implicit in the authenticated frame and old-generation ACK information cannot apply to a new generation.

**Send retention and retransmission.** Every BulkPage frame, including a zero-payload credit/control frame, is retained when sealed. The retained bytes are the exact sealed inner packet—28-byte `AeadHeader`, TLVs, Header MAC, ciphertext when present, and Payload MAC when present. Retransmission replays those bytes verbatim; it never re-seals modified plaintext or refreshed TLVs under the same key and sequence nonce. The outer `MeshRouteHeader` is not retained and may be freshly wrapped on retransmission. Cumulative and SACK ACK processing retires retained frames and releases their storage immediately. NACK retransmission is immediate when the named frame is still retained and belongs to the active send generation.

**ACK/NACK timers and profile.** Timers use the monotonic millisecond clock. The initial profile is: ACK delay 5 ms, configurable and clamped to 1–10 ms (`ACK_DELAY_MS`, `ACK_DELAY_MIN_MS`, `ACK_DELAY_MAX_MS`); initial RTO 100 ms (`INITIAL_RTO_MS`); minimum RTO 20 ms (`MIN_RTO_MS`); maximum base RTO 800 ms (`MAX_BASE_RTO_MS`); retransmission backoff capped at 8 times the current base RTO (`BACKOFF_CEILING_FACTOR`); per-sequence NACK cooldown 20 ms (`NACK_COOLDOWN_MS`); and rekey drain timeout 5,000 ms (`REKEY_DRAIN_TIMEOUT_MS`). RTT is sampled from a retired frame transmitted once, updates SRTT/RTTVAR, and clamps the base RTO to `[20, 800]` ms. Every timeout or NACK retransmission increments the transmission attempt and sets the next deadline using truncated exponential backoff `base * 2^attempt`, capped at `8 * base`. `Session::poll_timers` (alias `poll_reliability`) returns due exact retransmissions and standalone ACKs; `MeshPeer::poll_timers` wraps each inner packet in a fresh outer route shim; the sealed client transport's `pump_reliability` drives it from the idle callback pump, and `ExportSession::handle_packet` appends timer packets after processing a packet and exposes `poll_reliability`.

**NACK generation and duplicates.** A receiver records a NACK candidate only after Stage 1 Header MAC verification succeeds and Stage 2 Payload MAC verification fails. This resists off-path forgery but not on-path replay-with-corruption. NACK emission suppresses sequences already covered by cumulative or selective acknowledgement, deduplicates by the full transport identity, applies the 20 ms per-sequence cooldown, and applies the aggregate limit of 16 NACKs per 100 ms; the bounded history table holds at most 128 identities. A duplicate valid BulkPage frame is re-authenticated and refreshes or schedules ACK state without redispatched VFS, stream-engine, pager, or application delivery. Rejected or malformed frames still follow the lane's fail-closed or lossy ingress rule.

**Standalone and piggybacked ACKs.** Reverse BulkPage traffic piggybacks the receiver's current 24-byte ACK snapshot in `EXT_SACK_NACK` when the sender has no explicit record, and commits that piggyback only after sealing so the standalone timer is suppressed when equivalent or newer ACK state was sent. Standalone `Tack`/`Rack` frames are timer-driven and coalesced after the configured ACK delay when no newer piggyback was committed. A NACK-bearing standalone ACK is emitted immediately when a pending NACK passes the cooldown/rate checks rather than waiting for the ACK-delay timer. Standalone ACKs carry `HAS_PAYLOAD = 0` and an empty body on Metadata with `NOTAG` and are never retained or ACKed; ACK loss is tolerated because later ACKs refresh state and retransmission timers remain the fallback. An `EXT_SACK_NACK` record is parsed and encoded as the typed 24/32-byte record described in §4.5.1.

#### **6.3.7 RAS callback protocol and delivery state (P3, current)**

`Tfault_event` (140) carries the exact 60-byte encrypted body:

```text
 0..2   event_kind_le
 2      severity
 3      reserved = 0
 4..8   affected_id_le
 8..24  source_node_id[16]
24..32  event_seq_le
32..40  timestamp_ns_le
40..48  eta_ns_le
48..52  pid_le
52..60  proc_gen_le
```

Event kinds are `1 = link/NIC degraded`, `2 = correctable-memory threshold`, `3 = thermal/power throttle`, `4 = task migration`, and `5 = sticky writeback error`; any other kind is invalid. Severities are `0 = info`, `1 = warning`, `2 = critical`, `3 = fatal`; any other severity is invalid and reserved byte 3 MUST be zero. `timestamp_ns` is the sender's informational Unix-epoch wall-clock nanoseconds or 0 when unavailable; `eta_ns` is a relative nanosecond estimate or `u64::MAX` when absent. `pid == u32::MAX` means non-process-specific and requires `proc_gen == 0`; decoding rejects a nonzero process generation for that sentinel. `source_node_id` MUST match the authenticated peer; when the client has no bound peer identity, events fail source validation. The event sequence is monotonic per source boot and RAS subscription epoch (the epoch comes from the negotiated `Rversion` server epoch). A subscription is session-wide and all-kind when `FEAT_RAS_CALLBACKS` is negotiated; there is no per-kind wire subscription in this phase.

`Rfault_ack` (141) carries the exact 9-byte body `event_seq_le[8]` followed by `status[1]`: `0 = accepted` (including a duplicate), `1 = invalid`, and `2 = stale`; any other status is invalid. The acknowledgement uses the same server callback tag as the event. Malformed, truncated, or trailing bodies and extension TLVs on either callback are rejected.

**Deduplication and acknowledgement.** Clients deduplicate by `(subscription_epoch, source_node_id, event_seq)`. A new event is enqueued once and acknowledged `Accepted`; an exact duplicate is acknowledged `Accepted` without re-enqueueing and consumes no ring capacity; a previously unseen sequence behind the source's high-water mark for that epoch is acknowledged `Stale` without enqueueing; an invalid source or body is acknowledged `Invalid` without enqueueing. Sequence state is bounded per source (the client retains a high-water mark and at most 128 recent accepted sequences, so a gap older than that bound is classified stale rather than new). On the server, `Rfault_ack` is matched by callback tag and kind and retires only a pending `RasEvent` callback; a duplicate or unknown RAS acknowledgement is ignored without error or lease mutation. A RAS acknowledgement carrying a lease callback tag is a kind mismatch and leaves the lease entry pending. RAS callbacks never enter or call lease-broker state.

**Ordered Control delivery and tag correlation.** Lease revocations and RAS events share one per-session `OrderedControlQueue` ordered seal/write queue, so concurrent producers cannot invert Control sequence numbers or wire order. Callback tags are allocated per session with explicit pending kind (`LeaseRevoke` or `RasEvent`); acknowledgements are matched by tag and kind, lease acknowledgements additionally validate pending QID and generation, and RAS acknowledgements never mutate lease state. The sealed client transport's idle callback pump (`poll_idle_callbacks`, driven by `poll_sessions` without requiring another RPC) receives pushed callbacks while idle, passes a valid `Tfault_event` to the dedup/ring path, and writes its `Rfault_ack` on Control. A session emits proactive `Tfault_event`s only after negotiating `FEAT_RAS_CALLBACKS`: `SessionControl::send_ras_event` / `ExportSession::alloc_ras_callback` allocates a callback tag, seals one Control callback with no extension TLVs, and writes it under the ordered Control queue; `port::ras::publish_local_event` fans a validated event to registered subscribed session sinks.

**Bounded event ring and overflow policy.** Each client has a bounded event ring (default capacity 64). On overflow, the ring discards the oldest info/warning event; if none exists, an incoming info/warning event is discarded; if none exists and the incoming event is critical/fatal, the oldest queued event is discarded. Every discard increments a persistent overflow counter for the subscription lifetime that is not reset by reads. Duplicate events do not consume ring capacity. The current port ring is exposed to `/dev/ras/events` and `/dev/ras/overflow` under the ASCII/binary rules in §4.5.2.

**Current producer hooks.** P3 wires `publish_local_event` producer hooks and monitors for mesh link-degradation down transitions (`LinkRasTracker`/`mark_health`), union layer degradation (`UnionRasTracker`/`mark_degraded`), GPU fault-counter thresholds (`GpuFaultRas` on native V3D stats reads), task-migration lifecycle hooks (`migration_ras_begin/commit/abort`; public callable hooks exercised by tests, not yet invoked by a live migration engine), and the RK3588 thermal alarm monitor (`ThermalAlarmMonitor`, fed by `PwmFan::update`). These current hooks use deterministic placeholder local node ids where no authenticated local identity is bound. P5A adds the kind-5 (`WritebackError`) producer hook `publish_writeback_error` (non-process-specific, critical) called on sticky writeback/close/revoke barrier failures. The hooks and monitors are host-tested, not a claim of live hardware validation on RK3588/q35.

#### **6.3.8 Tsync, durability tiers, and writeback barriers (P5A, current)**

The four completion tiers are distinct and no lower tier implies a higher one: (1) **Transport ACK**—the peer authenticated transport receipt; (2) **Remote Write Completion**—the server/VFS accepted a write; (3) **Authoritative Commit**—the server published the write as current; (4) **Durable Commit**—the server completed the required archival-storage flush. `Rsync` means Durable Commit.

A `Tsync` request carries the fid's lease generation and travels on Metadata with an ordinary tag. On the client, `Mnt::sync`/`sync_fid` (and the fenced close/revoke barriers) first quiesce and drain the fid's dirty ranges, resolve the generation from the fid lease (or revoke generation), and send `Tsync`; `Rsync` is accepted only with the matching tag and empty body. On the server, `handle_tsync` validates the handle, authenticated client/owner, generation, and (when a lease table is installed) fence state, then calls `ExportVfs::sync(&qid)`; only `Ok(())` yields `Rsync`, while hook failure or the default unsupported implementation yields `Rerror`. On client success, dirty ranges and sticky writeback error are cleared and any barrier ranges are completed; on failure (including rekey-pump failure or missing feature) the client sets a sticky writeback error, keeps dirty ranges, publishes RAS kind-5 telemetry, and returns the error.

Under `FEAT_BURST_FENCED_WRITES`, a dirty close or a close of a fid carrying a sticky writeback error performs the drain + `Tsync` barrier before `Tclunk`. If the barrier fails, the client emits no wire `Tclunk`, retains the local handle and dirty/sticky state, and reports the error; a clean close emits `Tclunk` only after the barrier (or directly when nothing is dirty and no sticky error exists). The revoke barrier similarly drains and completes `Tsync` with the revoke lease generation before emitting `Rlease_ack`; a failed barrier emits no success `Rlease_ack`, sets the sticky writeback error, retains dirty ranges, publishes kind-5 telemetry, and leaves the server to fence the stale generation after the five-second timeout. A successful revoke barrier clears drained dirty ranges and emits `Rlease_ack` status 0 only after `Rsync`. The loop server's `LoopVfs::sync` and both architecture paths are wired through this same contract; `r9-9p` provides the codec, validation hooks, and `sync` handler hook.

P5A itself added no persistent local journal or asynchronous local write completion: the NVMe burst journal, `MNT_BURST_BUFFER` journal-committed synthetic `Rwrite`, asynchronous drain worker, and crash recovery/quarantine interface were not implemented in P5A. P5B (Phase 28, current) subsequently adds those semantics under the same negotiated feature and explicit mount policy in §7.2. Without that P5B policy/attachment, synchronous writes remain the legacy synchronous `Twrite`/`Tstream` path (with fence validation when the feature is negotiated), and a failed dirty-close barrier retains local in-memory handle/dirty-range state rather than a persistent journal.

## **7\. Distributed Cache Coherence & Volatility Contracts**

EXT\_QID\_VOLATILITY binds one of three mutually exclusive caching contracts to every walked or opened QID without colliding with Qid.qtype:

> 1. **Immutable (0x20):** Content-addressed blocks, static snapshots, and read-only binaries. Clients **MAY** cache pages indefinitely in DRAM/NVMe, skip Tstat/Twalk revalidation, promote contiguous 4 KB runs into 2 MB hardware superpages, and serve verified blocks to mesh peers.  
> 2. **Leased (0x40):** Mutable files (Fossil, shared workspaces). Valid SharedRead leases serve reads locally; ExclusiveWrite leases buffer uncommitted dirty frames locally until flush or Tlease\_revoke.  
> 3. **Volatile (0x80):** Dynamic synthetic devices (/proc, /dev, /net, \#G). Clients **MUST NOT** cache data, directory walks, or read-ahead pages. Transmit exact data with `PAGE_ALIGNED` clear.

### **7.1 ClientSet Reader Tracking**

Servers track active read leaseholders per inode using a 24-byte inline small-set optimization that spills to a heap Roaring Bitmap above four readers:  
pub enum ClientSet {  
    Empty,  
    Single(u32),  
    Inline { count: u8, ids: \[u32; 4\] },  
    Roaring(Box\<RoaringBitmap\>),  
}

### **7.2 Persistent local burst journal and asynchronous drain (P5B, current)**

**Scope and local `Rwrite` meaning.** P5B activates only when `FEAT_BURST_FENCED_WRITES` was negotiated, the mount carries the programmatic `MNT_BURST_BUFFER` mount policy bit (`0x0080`) and an attached `BurstBuffer` (`Mnt::attach_burst_buffer` / `enable_burst_buffer`), and the fid holds a valid `Leased` `ExclusiveWrite` grant bound to the authenticated `client_id`. Under those conditions an ordinary `Mnt::write` (`Twrite`) copies the application bytes into the persistent local block journal and returns local success only after the journal's body flush and FUA commit marker complete. That synthesized `Rwrite` success means **journal-committed local success**; it is not Remote Write Completion, Authoritative Commit, or Durable Commit, and the four tiers of §6.3.8 remain distinct with no lower tier implying a higher one. Without the negotiated feature, attached buffer, mount flag, or valid grant (including a read-only/shared lease, stale generation, invalidated lease, or wrong owner), writes remain on the legacy/synchronous path. In this landing local-journal synthetic completion applies to `Mnt::write` (`Twrite`); `Tstream` write batches remain on the synchronous stream path. `MNT_BURST_BUFFER` is currently a programmatic mount policy set through `Mnt::set_mount_flags` and activated by `attach_burst_buffer`; it is not yet parsed from `namec` `mount(2)` flags. `IMPLEMENTED_FEATURES` and default policies remain zero, so legacy peers/default boot negotiate nothing new.

**Versioned journal format and atomic append/commit.** The journal is a versioned, checksummed append log over the safe `BurstBlockDev` abstraction (4 KiB logical blocks) with fixed two-block (8 KiB) record slots. Blocks 0 and 1 hold alternating superblocks (`R9BSUP01`, version 1): 4 KiB block size, total blocks, data start 2, slot count, monotonic `super_seq`, persisted recovery `watermark`, record block count 2, zero reserved bytes, and a 32-byte BLAKE3 over the first 64 bytes. Records (`R9BREC01`, version 1) occupy a 128-byte header plus payload: magic, version, 32-bit atomic commit marker (`0` uncommitted, `0x434D4954` committed), monotonic sequence number `seq` starting at 1, `client_id_le[4]` and `lease_generation_le[8]` identity, stable `qid_path`, byte `offset` and payload length (bounded to `MAX_RECORD_PAYLOAD = 8064`), zero reserved bytes, and a 32-byte BLAKE3 payload checksum over the committed header prefix and payload; trailing slot bytes are zero. Append writes the uncommitted body with `fua = false`, issues an explicit device `flush`, then writes the committed record with `write_blocks(..., fua = true)`; the journal returns a sequence number and synthetic application success only after both the body flush and FUA commit succeed. A flush/FUA failure returns an error with no locally committed record, marks no dirty range, and emits no local success.

Flush and FUA semantics propagate explicitly through `SwapBlockDev::{flush, write_block_fua}` and `BurstBlockDev::{flush, write_blocks}`. The synchronous NVMe driver exposes `NvmeController::write_fua` using the NVMe `RW_FUA` control bit and its existing explicit `flush` command. `#S` exposes a FLUSH primitive (virtio-blk `VIRTIO_BLK_T_FLUSH`) and a write-then-flush FUA helper only; it owns no journal, commit, checksum, or watermark semantics—those live in `port::burst`. Devices that cannot provide a flush report `Unsupported` rather than durable success.

**Ordering, bounds, backpressure, and asynchronous drain.** Journal sequence order preserves overlapping-write order: records drain in ascending `seq` and are never coalesced or reordered across overlapping byte ranges. Drain batches are bounded (default 8 records and 32 KiB) and never mix different client/generation identities or different `qid_path`s; a single record always forms a batch for bounded progress. Capacity is bounded by configured record/byte limits and physical slots; exceeding capacity returns application backpressure (`burst journal full`) before any media write, never silently dropping data. Revocation barriers enter a bounded priority queue (default 16) and are serviced before ordinary batches; queue exhaustion returns `Full`. The asynchronous `kproc` drain worker (`kproc::spawn_burst_drain_worker`, entry `port::burst::burst_drain_worker_entry`) steps registered targets through `step_drain_targets`; ordinary RPCs and the callback pump never wait on it. Each drained record is sent as a fenced `Twrite` carrying the record's recorded client/generation fence (not the live fid's current generation) and must reply with the exact byte count.

**Remote durability, sticky errors, and barriers.** A journaled record is reclaimed only after remote Durable Commit: drain writes are followed by `Tsync`/`Rsync`, and `mark_durable_for_qid` advances only the contiguous durable prefix, persists the new recovery watermark in a FUA superblock write, and only then removes entries/slots. `Tsync` and the dirty-close/revoke barriers of §6.3.8 first drain all pending journal records for the fid's qid, validate the lease generation, send `Tsync`, accept only a matching empty `Rsync`, and clear dirty ranges and the sticky writeback error only on success. A drain write failure, short reply, or `Tsync` failure sets a sticky writeback error on the fid, publishes RAS kind-5 (`WritebackError`) telemetry through the existing producer hook, and retains the journal contents and non-durable state for diagnosis/recovery. A fence error (`stale`, `stale generation`, `invalid lease generation`, `permission denied`, `client fenced`) instead quarantines the qid/generation and invalidates the local lease rather than retrying against a newer owner. Under `FEAT_BURST_FENCED_WRITES`, a dirty close or a close of a fid with a sticky error or pending/quarantined journal performs the drain + `Tsync` barrier before `Tclunk`; if the barrier fails, no wire `Tclunk` is emitted and the local handle, dirty state, sticky error, and journal contents are retained.

**Crash scanning and idempotent recovery.** `BurstBuffer::open` reads both superblocks, validates magic/version/geometry/reserved bytes/checksum, and selects the valid superblock with the highest `super_seq` (highest slot on a tie); absent formatted metadata returns `NotFormatted`, while only invalid metadata returns `Corrupt`. It scans every slot: empty slots are skipped; marker-zero uncommitted records are ignored and counted (`ignored_uncommitted`); bad magic/version/marker, checksum mismatch, invalid length/offset/identity, wrong slot for the sequence, duplicate sequences, or nonzero reserved/trailing bytes are rejected and counted (`corrupt_records`); valid committed records above the persisted watermark with a matching slot are recovered in ascending sequence order as pending and drained idempotently; records at or below the watermark are skipped; device read errors abort open. Partial/torn records are never accepted as committed, and valid committed records are never silently abandoned—they remain pending unless a lease/fence decision explicitly quarantines them. Open is idempotent across repeated hard-kill/re-open cycles.

**Revocation timeout, offline lease loss, and privileged quarantine replay.** A failed revoke barrier, revoke timeout, or offline lease loss invalidates the local lease and quarantines undrained journal records for the qid with a sticky reason instead of silently discarding them or replaying them under a newer generation. A failed revoke barrier emits no success `Rlease_ack` (status 0 only after `Rsync`), sets the sticky writeback error, publishes RAS kind-5 telemetry, and leaves the five-second server timeout to fence the stale generation. Quarantined ranges expose sequence, `qid_path`, client id, lease generation, byte offset/length, and error to a privileged caller through `RecoveryInterface` (`Mnt::burst_recovery_interface`) governed by a `RecoveryAuthority` policy. `RecoveryInterface::replay` requires caller privilege, matching authority id and exact recorded qid/client/generation fields, `observed_generation == lease_generation`, and a policy `prove_current` confirmation; the `LeaseRecoveryAuthority` adapter requires the lease broker's current generation and fenced-write validation to accept the same client/generation. Only then is the range requeued for normal drain; denied, malformed, or stale proofs leave it quarantined (`Permission`, `InvalidProof`, or `NoAuthority`). The recovery interface is a privileged Rust API, not a `#` device or namespace.

**Current limits.** No real hardware `#S`/NVMe power-cut venue run has been performed (GATE-VENUE outstanding); host gates exercise fault-injecting block-device models. `MNT_BURST_BUFFER` is programmatic (`Mnt::set_mount_flags`/`attach_burst_buffer`), not yet wired through `namec` `mount(2)` flags; recovery is a privileged API, not a device; the kproc worker is spawned through `kproc::spawn_burst_drain_worker` rather than automatically at boot; `Tstream` writes remain synchronous. P6A checkpoint sharding and P6C I/O forwarding are not implemented by P5B.

## **8\. Accelerated Namespace Resolution, Soft Mesh Mounts & Union Walks**

> 1. **Exact Roaring Layer Filters:** Static and leased union directories publish compressed RoaringBitmap filters of salted 32-bit entry hashes ((parent\_qid\_lo as u32) ^ name\_hash). UnionMountTable (port/src/union.rs) eliminates non-matching remote layers in O(1) local RAM lookups with zero false positives and zero network probes.  
> 2. **Speculative Parallel Walks:** Matching static layers and dynamic device layers (dynamic\_layer\_mask) are walked concurrently; the highest-priority positive reply populates the quotiented TPHT UnionRouteEntry cache while slower probes are cancelled.  
> 3. **Partition-Isolated Soft Mounts (MNT\_MESH\_SOFT):** When a mesh peer exceeds its EXT\_DEADLINE budget or becomes unreachable, UnionMountTable marks that peer's route degraded, bypasses it on subsequent union walks until background keepalives restore health, and returns clean Etimedout/Eio errors on isolated mounts instead of wedging caller proc slots.

## **9\. Zero-Copy DMA Paging & Cross-Architecture Memory Rules**

### **9.1 Two-Stage Ingress & Lazy Fault Decryption**

> 1. **Pre-Allocation Validation:** The ingress path runs Stage 1 (verify\_header\_stage) on the first 28 \+ ext\_len \+ 16 bytes. Forged Size fields or replayed headers are dropped before touching the physical frame allocator.  
> 2. **Ciphertext placement:** Eligible BulkPage reads may land in private aligned frames. Bound each destination by the actual remaining ciphertext, excluding the MAC. Verify the complete packet and validate opcode, count, pending request and destination range before publishing any ticket. An unaligned file offset or non-pager read uses the byte path unless placement is explicitly supported.
> 3. **Page-fault decryption:** Materialize only the valid ciphertext range of each ticket at the counter in §6.2. Initialize any unused plaintext suffix locally where the mapping requires zeros. Never decrypt zero-filled storage as missing ciphertext. A partial write preserves unrelated destination bytes; a short read alone does not establish EOF. Release unpublished storage on failed or cancelled ingress.

#### **9.1.1 Committed-page digest verification, sidecars, and recovery (P4A, current)**

When a page has a manifest sidecar digest, `SessionPageMaterializer` decrypts only the ticket's valid prefix, zeroes the suffix (`page[valid..].fill(0)`), computes BLAKE3 over the complete 4 KiB committed representation, and compares the 32-byte result in constant time. On any mismatch it zeroes the scratch page, returns `PagerFaultError::MemoryIntegrityMismatch` without invoking the architecture commit routine or publishing a mapping, and the backing table transitions the slot to `QUARANTINED`; the quarantined ticket/PFN is retained and an unchanged-ticket restage is refused. Only a matching page reaches `commit_plaintext_frame` (`commit_dual_path_and_scrub`, including the cache-hot fault line, non-temporal remainder, and SIMD scrub), after which the scratch page is zeroed. The fault/abort paths carry the stable error text `bulkpage: MemoryIntegrityMismatch` (`pager_fault_reason`) through both `x86_64` and `aarch64` handlers.

The digest and recovery coordinates travel in an atomic `PageSidecar` (`digest: Option<[u8; 32]>`, `recovery: Option<PageRecoveryMetadata>`) stored under the same slot sequence word as `SealedPageTicket`; publication, restaging, abort, and clearing update ticket and sidecar together. `PageRecoveryMetadata` carries the mount/channel `recovery_handle[8]`, aligned `file_offset`, authoritative `valid_len`, `expected_identity = (authority_id, qid_path, qid_vers, page_index)`, and `retry_count`. Copying ingress (`stage_verified_bulk_with_manifest`) and direct-frame ingress (`stage_direct_page` / `receive_page_with_manifest`, wired through `aead_loop`) apply the same sidecar rules; a clean restage resets `retry_count` to zero, and a restage must preserve the prior identity and `valid_len` and present a fresh ticket.

Recovery runs outside trap context. Architecture fault handlers mark resolution with `FaultContextGuard`, and no network RPC is permitted while `in_trap_context()` is true. On a mismatch with a registered recovery job, the handler frees the fault frame and queues a bounded recovery request (queue limit 64) with the process id and fault address, then parks the process; if no `PageRefetcher` provider is installed (`recovery_available()` false), the request or handler fails closed with `MemoryIntegrityMismatch` instead of retrying blindly. A queued job consumes at most `MAX_PAGER_RETRIES = 3` attempts (recorded in the sidecar); the pager-recovery worker (`ensure_recovery_worker` at exec, `pager_recovery_worker_entry`, `kproc::spawn_pager_recovery_worker`) calls the provider's `refetch_page` only outside trap context, restages a verified clean page on success, and wakes the parked process (or reports `WakeFailed`); a failed refetch schedules bounded retries and exhaustion fails closed. `devmnt::refetch_recovery_page` refuses trap context, checks the retry bound, reads only the authoritative `valid_len` bytes, rejects a short reply, and verifies the expected digest in constant time. The mount-specific `PageRefetcher` registration hook remains policy integration; there is no in-drain network refetch.

During a rekey retiring-generation drain, `materialize_retiring_generation_release` quiesces faults, materializes matching still-sealed generation-`g` slots before RX key scrub, and on any integrity mismatch fails closed: the mismatched slot is quarantined, every other still-sealed slot of that retiring generation has ticket and sidecar cleared and its frame released, the session fails closed and zeroizes the retiring-generation keys, and `MemoryIntegrityMismatch` is returned with no network refetch or recovery queue entry. Migration, sparse-zero, and LZ4 pager paths remain explicitly unchanged and outside P4A scope.

### **9.2 Normative Hardware Memory & Side-Channel Requirements**

Implementations across all supported architectures **MUST** enforce three microarchitectural invariants in the fault and teardown paths:

> 1. **Cache-Hot Fault Line \+ Non-Temporal Bulk Stores:** Write the 64-byte cache line containing the faulting virtual address using normal cacheable stores so it resides hot in L1, while streaming the remaining 4,032 bytes using non-temporal stores followed by a store barrier so bulk page-ins do not evict active working sets.  
> 2. **Vector / SIMD Register Scrubbing:** Zero all SIMD/vector registers touched during in-kernel ChaCha20/BLAKE3 execution prior to returning to user mode.  
> 3. **Cross-Domain Frame Sanitization:** Zero physical frames and clean/invalidate data cache lines whenever a page transitions between distinct cryptographic security domains or legacy bounce buffers.  
> * **Informative Architecture Profiles:**  
  * **x86\_64:** Cached VMOVAPS for the fault line, MOVNTDQ \+ SFENCE for non-temporal lines, VPXOR across xmm/ymm registers before user return, and CLFLUSHOPT on bounce-buffer sanitization.  
  * **aarch64:** Normal STP/STR (Q registers) for the fault line, non-temporal pair stores (STNP) \+ DMB ISH for remaining lines, EOR vN.16b, vN.16b, vN.16b across used NEON registers before ERET, and DC ZVA / DC CIVAC \+ DSB ISH on domain transitions.

#### **9.2.1 NUMA-local allocation profile (P4B, current)**

NUMA is a local allocation optimization and has no wire-negotiation bit or feature flag; legacy transports are unaffected. Firmware discovery builds PFN-range and CPU-to-domain maps with domain 0 fallback: x86_64 parses ACPI SRAT memory/processor affinity entries and optional SLIT relative-distance matrices, using MADT CPU order for the CPU map and never inferring affinity by slicing APIC bits; aarch64 parses device-tree `numa-node-id` properties on memory nodes and `/cpus/cpu@*` nodes in SMP discovery order. Absent, malformed, or empty firmware topology leaves the single-domain domain-0 path unchanged.

`port::palloc` keeps clean and dirty 4 KiB pools per memory domain while `active`, `managed`, pin accounting, and 2 MiB block state remain global and authoritative under the existing `PAGE_ALLOC` lock rank (70). Allocation is local-first to the requesting CPU's domain, then tries remote domains in topology preference order (SLIT distance order when known) before eviction or OOM. Freed frames return to their origin (home) domain's dirty pool. High-water refill, dirty-frame zeroing, pin exclusion, and the evictor path are preserved; the evictor still runs with `PAGE_ALLOC` released. A 2 MiB superpage window forms only when all 512 frames belong to one domain, and demotion/refill returns frames to that origin domain, so superpages never span domains.

Out-of-place pager materialization threads the faulting CPU's consumer-domain hint through fault allocation and `ArchFaultCommit::commit_plaintext_frame`; the fault path allocates local-first with remote fallback. In-place pages stay at their staging cipher-frame placement and are explicitly excluded from the fault-local guarantee (the materializer passes `DomainHint::NONE` and the staging PFN). No NIC-DMA or device-aware placement was added; NIC-DMA placement and expected-consumer in-place staging remain future work. `AeadBackingTable` remains a generic ticket store rather than a physical-frame allocator.

## **10\. Legacy Interoperability Gateway**

port/src/legacy\_9p.rs mediates cleartext connections negotiating "9P2000", "9P2000.u", "9P2000.e", or "9P2000.L" in Tversion:

> 1. **Pinned Bounce Buffers:** Cleartext legacy frames never enter BackingStore directly; they pass through non-pageable, pre-pinned kernel bounce frames, encrypting on ingress and decrypting on egress, followed by immediate zeroization and cache-line clean/invalidation.  
> 2. **RFNOLEGACY Containment:** Processes invoking rfork(RFNOLEGACY) (mandatory for factotum alongside /proc/self/ctl noswap and private) **MUST** be blocked from mounting, binding, walking, or inheriting channels backed by the legacy gateway.

## **11\. Security Considerations**

> 1. **Pre-MAC Allocation Exhaustion:** Enforcing \\text{Size} \\le \\min(\\text{msize}, 16\\text{ MiB}) and verifying the 16-byte Header MAC *before* allocating UninitializedFrame descriptors prevents unauthenticated stream peers from exhausting physical memory via oversized Size headers.  
> 2. **Cross-Lane Nonce Separation:** Binding lane (0..=2), direction (1..=2), and generation (u32) into the 19-byte HKDF info label ensures independent lane sequence counters never reuse a (cipher\_key, nonce) pair, while 1 \+ 64 \\cdot \\text{page\\\_idx} sub-counters prevent intra-packet keystream overlap up to 2^{26} pages per packet.  
> 3. **Stateless Forgery & Volume Isolation:** Using 128-bit Keyed BLAKE3 tags (mac\_tag\[16\]) bound to authority\_id and per-volume HKDF secrets prevents birthday-bound tag guessing and confines secret compromise to a single storage volume.  
> 4. **Pooled Channel Isolation on Lease Timeout:** Fencing unresponsive leaseholders per client\_id via lease\_generation bumps prevents a single wedged or malicious tenant from severing shared node-to-node pooled mounts.
> 5. **Stale-Drain and Quarantine Isolation (P5B):** Every journal record binds `client_id` and `lease_generation`, and drain sends the record's recorded fence rather than inheriting a newer live generation; stale/invalid/denied fence errors quarantine that qid/generation and invalidate the local lease, so an old-generation record never overwrites a newer writer. Revocation barriers take priority over ordinary drain and emit no success `Rlease_ack` unless drain plus `Tsync`/`Rsync` commits durably; a timeout quarantines undrained ranges and lets the server fence the stale generation. Failed dirty-close barriers emit no wire `Tclunk` and retain the local handle/journal for diagnosis. Quarantined identity/generation/range/error metadata is disclosed only to a privileged `RecoveryAuthority`, and replay requires an explicit proof that the recorded generation is still authoritative (and, under `LeaseRecoveryAuthority`, broker generation plus fence validation); an unproven or stale replay stays quarantined. Journal capacity, batch sizes, priority barriers, and recovery disclosure are bounded, converting overload into application backpressure rather than silent data loss or unbounded memory growth. Partial/torn records are rejected on crash scan and valid committed records are recovered idempotently or explicitly quarantined; reclamation occurs only after remote Durable Commit.

## **12\. Wire Identifiers & Discovery Endpoints**

> * **Protocol Dialect String:** "9P2000.aead"  
> * **Handshake Suite String:** "Noise\_IKpsk2\_25519\_ChaChaBLAKE3\_BLAKE3"  
> * **Default TCP / UDP Service Port:** 564  
> * **Link-Local Mesh Multicast Discovery:** IPv4 239.9.9.9:9999, IPv6 ff02::9:9 port 9999

## **13\. References**

### **13.1 Normative References**

> * **\[RFC2119\]** Bradner, S., "Key words for use in RFCs to Indicate Requirement Levels", BCP 14, RFC 2119, March 1997\.  
> * **\[RFC8174\]** Leiba, B., "Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words", BCP 14, RFC 8174, May 2017\.  
> * **\[RFC5869\]** Krawczyk, H. and P. Eronen, "HMAC-based Extract-and-Expand Key Derivation Function (HKDF)", RFC 5869, May 2010\.  
> * **\[RFC7748\]** Langley, A., Hamburg, M., and S. Turner, "Elliptic Curves for Security", RFC 7748, January 2016 (X25519).  
> * **\[RFC8439\]** Nir, Y. and A. Langley, "ChaCha20 and Poly1305 for IETF Protocols", RFC 8439, June 2018 (cited for ChaCha20 cipher layout only).

### **13.2 Informative References**

> * **\[9P2000\]** Pike, R., et al., "The Plan 9 Resource Sharing Protocol", Bell Laboratories, 4th Edition Plan 9 Manual, 2002\.  
> * **\[BLAKE3\]** O'Connor, J., et al., "BLAKE3: One function, fast everywhere", 2020\.  
> * **\[Noise\]** Perrin, T., "The Noise Protocol Framework", Revision 34, 2018\.  
> * **\[TPHT-2026\]** Tang, S., Mai, Z., Kuszmaul, B. C., and Conway, A., "Succinct and Fast Tiny Pointer Hash Tables", arXiv:2607.28892v1, 2026\.  
> * **\[Roaring-2016\]** Lemire, D., Ssi-Yan-Kai, G., and Kaser, O., "Consistently faster and smaller compressed bitmaps with Roaring", arXiv:1603.06549, 2016\.

## **Appendix A. Revision History & Verification Gate Pins**

### **A.1 Consolidated Phase History**

> * **Phase 3 (2026-11-24, D-05..D-08):** Fixed ChaCha20 state layout to RFC 8439 (32-bit counter \+ 96-bit nonce) and standardized on truncated/full Keyed BLAKE3 in place of HMAC-BLAKE3.  
> * **Phase 4 (2026-11-24/25, D-06..D-28, P1..P9):** Settled 28-byte little-endian envelope offsets; replaced per-FID HKDF with connection/direction HKDF \+ BLAKE3 transcript chaining; isolated EXT\_QID\_VOLATILITY from Qid.qtype (D-27); defined Trekey/Rrekey (138/139) and NOTAG (0xFFFF) in-band re-keying; established 1 \+ 64 \\cdot \\text{page\\\_idx} ChaCha20 block counters.  
> * **Phase 5 (2026-11-25, CORR-03, D-07..D-13):** Replaced TPHT TinyPtr StatefulHandle with server-assigned 8-byte generational slab handles (ds/src/slab.rs \+ port/src/fid.rs, \#\!\[forbid(unsafe\_code)\], gen wrapping 65535 \-\> 1).  
> * **Mesh & factotum Consolidation (2026-12-06):** Added MeshRouteHeader and 3-lane HKDF separation (Control, Metadata, BulkPage) with 64-packet datagram replay window; added 16-byte pre-allocation Header MAC ("r9 hdr mac") and FrameFlags conditional 4 KB alignment; disambiguated AFID\_REKEY (0xFFFFFFFD), FID\_CURRENT (0xFFFFFFFE), NOFID (0xFFFFFFFF), and server callback tags (0x8000..=0xFFFE); widened StatelessCap to 36 bytes (128-bit tag \+ authority\_id); converted EXT\_DEADLINE to relative nanosecond hop budgets; split ExtMask into mandatory (0..=7) and skippable advisory (8..=15) zones; settled D-16 on Noise\_IKpsk2\_25519\_ChaChaBLAKE3\_BLAKE3 via libstd\_r9 factotum; added aarch64 memory/SIMD parity profile alongside x86\_64.

> * **Wire Documentation Alignment (2026-12-23):** Documented the existing Tlease\_revoke num\_blocks/range encoding and Rlease\_ack client\_status field. This records the implemented wire fields and does not introduce a new opcode or feature; strict range validation and generation/status handling remain assigned to their implementing phases.
> * **P0 Common Protocol Foundations (2026-12-23, P0.1-P0.11):** Corrected §6.3.3 Tlease\_revoke (num\_blocks\_le\[4\] plus block ranges) and Rlease\_ack (client\_status\[1\]) bodies with strict checked num\_blocks \* 8 range-length validation; added §6.1.1 locked optional Tversion/Rversion tails (trailing lengths 0/4 and 0/2/6), the bits 0..5 feature-mask registry, dependency closure, legacy retry, required-feature mount policy, and full-version-frame transcript absorption; added the Appendix A.3 status matrix (P0 foundations current; every later feature bit not implemented/disabled); pinned the six P0 gates in Appendix A.2. At P0 landing, feature-specific opcodes for P1, P3 and P5A were reserved and not current.
> * **P1 Reliable BulkPage (2026-12-23, P1.1-P1.10):** Added the feature-gated `Tack`/`Rack` (142/143) Metadata exception with `NOTAG`, all-zero handle, empty body, and `EXT_SACK_NACK`; the typed 24-byte / 32-byte `EXT_SACK_NACK` record with sentinel-safe `ack_floor` and SACK arithmetic, cumulative/selective retirement, monotonic ACK processing, and 32-byte `msize` accounting; bounded exact-byte retention and retransmission (`48`-frame sequence distance, default 512 KiB / hard `48 * 32 KiB` retained-byte ceiling, backpressure without sequence bypass); Stage-1-verified NACK generation with dedup/cooldown/rate limits; duplicate-valid-frame ACK refresh without redispatch; coalesced timer-driven standalone Metadata ACKs, piggybacked BulkPage ACK state, monotonic RTT/RTO estimation and truncated exponential backoff; and bidirectional send-direction rekey drains with session-wide `REKEY_CANCEL = 3` and fail-closed MARKER/CANCEL crossing or post-cutover cancellation. Feature bits remain default-disabled behind explicit mount/server policy (`IMPLEMENTED_FEATURES = 0`); legacy peers see no new opcode or TLV. `r9-9p` and `r9term-proto` mirror the ACK tags/record accounting; `r9-9p` validates and accepts standalone ACK frames without running a userland retransmission engine. Pinned the eleven P1 gates in Appendix A.2.
> * **P3 RAS Callbacks and Binary Producers (2026-12-23, P3.1-P3.7):** Added the feature-gated `Tfault_event`/`Rfault_ack` (140/141) Control callback pair with server callback tags, all-zero handle, exact 60-byte event and 9-byte ACK bodies, byte-exact 136/85-byte sealed frames with no TLVs, source-node validation, per-epoch event-sequence dedup, duplicate/stale/invalid ACK statuses, bounded client event ring with persistent overflow policy/counter, ordered Control producer queue with tag/kind correlation, lease isolation, and idle callback pump delivery (§6.3.7). Added per-open `EXT_OBINARY` producer state through `devmnt`/`exportfs`/`namec`/`r9-9p`, binary `/dev/ras/events` (60-byte records), `/dev/ras/overflow` (8-byte count) with ASCII default unchanged (§4.5.2), versioned bounds-checked binary `/proc/<pid>/status`, and current mesh/union/GPU/migration/RK3588 thermal producer hooks through `publish_local_event`. `FEAT_RAS_CALLBACKS` remains default-disabled behind explicit mount/server policy (`IMPLEMENTED_FEATURES = 0`); legacy sessions exchange no RAS frames or TLVs. Pinned the six P3 gates in Appendix A.2.
> * **P4B NUMA-Local Allocation (2026-12-23, P4B.1-P4B.6):** Added x86_64 ACPI SRAT/SLIT parsing and aarch64 device-tree proximity-domain discovery with domain 0 fallback and PFN-range/CPU maps; domain-aware clean/dirty 4 KiB pools in `port::palloc` preserving global active/managed/pin accounting and the existing `PAGE_ALLOC` rank; local-first allocation with topology/SLIT-order remote fallback before eviction or OOM; free-to-origin-domain; preserved high-water refill, zeroing, pin exclusion and evictor; single-domain-only 2 MiB superpages; fault-local out-of-place materialization with in-place staging-placement exclusion; no NIC-DMA placement and no wire feature bit (§9.2.1). Pinned the six P4B gates in Appendix A.2.
> * **P2 BulkPage Multipath (2026-12-23, P2.1-P2.7):** Added a fixed four-route authenticated `MeshPeer` route table shared by client and server adapters, with separate local `route_epoch` and rekey-only `path_epoch_le`; endpoint admission/rebind only after full two-stage inner authentication and peer/source validation; untrusted outer route hint validation; bounded route health, RTT/base-RTO, failure and retransmit counters; BulkPage-only affinity by `stream_id` or RPC tag with round-robin for new independent work and never per-frame round-robin; bounded one-unacknowledged-frame-per-stream/RPC tracking including failover; exact-inner-packet retransmission on a healthy alternate route with a fresh outer shim; global P1 sequence/replay/byte bounds; and soft-mount/union/mesh health integration (§4.1, §6.3.2). `FEAT_MULTIPATH` remains behind explicit policy (`IMPLEMENTED_FEATURES = 0`, default masks zero); Metadata/Control and TCP behavior are unchanged, and metadata multipath, TCP multipath, multiple outstanding frames per stream, same-stream reordering, and latency-weighted scheduling remain out of scope. Pinned the five P2 gates and supporting integration/unit pins in Appendix A.2.
> * **P4A Pager Integrity Manifests and Recovery (2026-12-23, P4A.1-P4A.9):** Added typed advisory `EXT_PAGE_MANIFEST` bit 9 (32-byte header plus 1..=8 36-byte entries, worst-case 320-byte value/328-byte record, exact canonical page BLAKE3 over valid plaintext plus zero suffix) and msize/read-cap accounting (§4.5.3, §6.2.2); explicit `PageManifestCapability` authority opt-in so mutable/`SimpleVfs` exports do not become content-addressed by volatility alone, with authority/QID/version/page-index/valid_len binding to authenticated requests and transient short reads rejected as manifests (§5.2.1); atomic ticket/sidecar publication for copying and direct-frame ingress; constant-time commit-time digest verification after suffix zeroing, scratch scrub, quarantined tickets/PFNs, and no commit or mapping on mismatch; outside-trap worker refetch with bounded retries, park/wake-or-fail, `devmnt` recovery helper, and fail-closed `MemoryIntegrityMismatch` when no provider is installed (§9.1.1); retiring-generation mismatch fail-closed cleanup with no in-drain refetch; `r9-9p` TLV/msize codec parity. `FEAT_PAGE_MANIFEST` remains behind explicit policy (`IMPLEMENTED_FEATURES = 0`, default masks zero); migration/sparse/LZ4 are unchanged and outside scope; direct-frame manifest integration is through `aead_loop`/`pager_bridge` APIs and mount-specific `PageRefetcher` registration remains policy integration. Pinned the seven P4A gates and scope pin in Appendix A.2.
> * **P5A Lease Correctness and Durable Sync (2026-12-23, P5A.1-P5A.7):** Added mandatory `EXT_LEASE_FENCE` bit 7 (`client_id_le[4]`, `lease_generation_le[8]`, 12-byte value / 16-byte record, msize accounting, old-peer fail-closed, feature-gated on `FEAT_BURST_FENCED_WRITES`), authenticated-client/owner binding, and stale/above/mismatch rejection (§4.5.4); feature-gated whole-FID `Tsync`/`Rsync` (144/145) on Metadata with ordinary tags, `lease_generation_le[8]` body / empty reply, and `ExportVfs::sync` durable hook (§6.1.4, §6.3.8); real exclusive-write grant/revoke/downgrade with nonzero generation/mode propagation through `EXT_QID_VOLATILITY`, tag/kind/QID/generation/status-validated `Rlease_ack`, complete bounded dirty range tracking and write quiescing, and five-second timeout fencing with no false success (§6.3.3); dirty-close and revoke barriers that drain plus `Tsync` before `Tclunk`/`Rlease_ack`, failed-close retention of local handle/dirty state with no wire `Tclunk`, sticky writeback errors, and RAS kind-5 telemetry (§6.3.8); `r9-9p` codecs/validation hooks and loop-server sync integration. `FEAT_BURST_FENCED_WRITES` remains behind explicit policy (`IMPLEMENTED_FEATURES = 0`, default masks zero); synchronous writes remain legacy/synchronous, and P5B NVMe burst journal/asynchronous local completion is not implemented in P5A. Pinned the five P5A gates in Appendix A.2.
> * **P5B NVMe Burst Journal and Asynchronous Drain (2026-12-23, P5B.1-P5B.8):** Added `port/src/burst.rs` (`#[forbid(unsafe_code)]`) with a versioned alternating-superblock 8 KiB record journal (`R9BSUP01`/`R9BREC01`, version 1, monotonic `super_seq`/`seq`, persisted recovery `watermark`), `client_id`/lease-generation identity, qid/byte ranges, BLAKE3 payload checksums, atomic commit marker, body flush plus FUA commit, bounded capacity/backpressure and batches, overlapping-write sequence ordering, generation/qid-fenced drain batches, bounded revoke-priority barriers, crash scanning/idempotent recovery, reclamation only after remote Durable Commit with persisted watermark, and quarantine metadata (§7.2). Added explicit `SwapBlockDev::{flush, write_block_fua}` / `BurstBlockDev` propagation, `#S` FLUSH (no journal semantics in `#S`), and synchronous NVMe `write_fua` with `RW_FUA`/`flush` reuse; `MNT_BURST_BUFFER` journal-committed local `Rwrite` on `Mnt::write` under explicit feature/mount policy and a valid ExclusiveWrite lease; async `kproc` drain worker; sticky writeback errors on `Tsync`/dirty-close with RAS kind-5 and no wire `Tclunk` on failed close; revoke-timeout/offline lease-loss quarantine, privileged `RecoveryInterface`/`Mnt::burst_recovery_interface` and `LeaseRecoveryAuthority` proof-gated replay with no false `Rlease_ack`. `FEAT_BURST_FENCED_WRITES` remains behind explicit policy (`IMPLEMENTED_FEATURES = 0`, default masks zero); `MNT_BURST_BUFFER` is programmatic (`Mnt::set_mount_flags`/`attach_burst_buffer`) and not yet wired through `namec` `mount(2)` flags; recovery is a privileged API not a `#` device; `Tstream` writes remain synchronous; no real hardware `#S`/NVMe power-cut venue run (GATE-VENUE outstanding; host fault-injecting models pass); P6A/P6C remain not implemented. Pinned all eight P5B gates in Appendix A.2.

### **A.2 Normative Verification Gate Pins**

> * **Key Schedule & Framing:** session\_derive\_known\_answer, aead\_transport\_lanes\_derive\_disjoint\_keystreams\_at\_seq\_zero, aead\_transport\_header\_mac\_rejects\_oversized\_msize\_before\_alloc, aead\_transport\_wire\_data\_pages\_decrypt\_alone\_at\_their\_block\_counter, aead\_transport\_datagram\_replay\_window\_accepts\_reordered\_4k\_pages.  
> * **Handles & Capabilities:** aead\_fid\_layout\_stateful\_handle\_is\_never\_zero, aead\_fid\_resolve\_is\_one\_slot\_read\_and\_zero\_locks, aead\_fid\_resolve\_rejects\_wrong\_client\_epoch\_and\_shard, aead\_fid\_alloc\_routes\_cpu\_zero\_and\_spills\_over\_round\_robin, aead\_fid\_stateless\_cap\_verifies\_128bit\_volume\_scoped\_tag, aead\_negotiate\_end\_to\_end\_handle\_from\_another\_connection\_is\_refused.  
> * **Handshake & In-Band Re-Keying:** noise\_ik\_roundtrip\_derives\_matching\_session\_secret\_and\_cap\_token, factotum\_ctl\_never\_echoes\_bang\_prefixed\_private\_fields, session\_rekey\_confirm\_is\_keyed\_blake3\_of\_label\_and\_generation, aead\_transport\_rekey\_control\_messages\_carry\_notag, aead\_transport\_rekey\_compound\_notag\_closes, aead\_negotiate\_live\_factotum\_noise\_ik\_mounts\_and\_rekeys.
> * **P0 Foundations (Phase 21):** aead\_lease\_callback\_wire\_exact\_lengths, aead\_negotiate\_feature\_mask\_intersection\_and\_legacy\_fallback, aead\_negotiate\_required\_feature\_downgrade\_is\_refused, aead\_transport\_ingress\_reports\_stage\_generation\_lane\_and\_seq, aead\_control\_callback\_pump\_services\_idle\_client\_in\_order, aead\_userland\_unknown\_advisory\_records\_skip\_cleanly.
> * **P1 Reliable BulkPage (Phase 22):** aead\_transport\_stage1\_verified\_nack\_and\_cum\_ack, aead\_transport\_retransmit\_exact\_bytes\_and\_sequence\_floor, aead\_transport\_sack\_sentinel\_and\_retirement\_arithmetic, aead\_transport\_standalone\_ack\_metadata\_no\_loop, aead\_transport\_duplicate\_valid\_frame\_refreshes\_ack\_without\_redispatch, aead\_transport\_retained\_byte\_and\_sequence\_backpressure, aead\_transport\_rekey\_drains\_client\_and\_server\_bulk\_directions, aead\_transport\_rekey\_cancel\_valid\_in\_either\_direction\_before\_cutover, aead\_transport\_rekey\_marker\_cancel\_crossing\_fails\_closed, aead\_transport\_rekey\_never\_resumes\_cutover\_generation, aead\_transport\_tlv\_overhead\_never\_exceeds\_msize.
> * **P3 RAS Callbacks and Binary Producers (Phase 24):** aead\_control\_proactive\_fault\_callback\_delivers\_ras, aead\_control\_ras\_ack\_correlation\_never\_mutates\_lease, aead\_control\_ras\_duplicate\_ack\_without\_reenqueue, aead\_control\_ras\_ring\_overflow\_accounting, aead\_control\_concurrent\_producers\_preserve\_sequence\_write\_order, aead\_obinary\_ras\_and\_proc\_reject\_unaligned\_or\_truncated\_reads.
> * **P4B NUMA-Local Allocation (Phase 26):** numa\_local\_allocation\_and\_remote\_fallback, numa\_free\_returns\_to\_origin\_domain, numa\_pin\_highwater\_eviction\_and\_zeroing\_preserved, numa\_superpage\_never\_spans\_domains, numa\_out\_of\_place\_fault\_frame\_is\_fault\_local, numa\_single\_domain\_fallback\_is\_unchanged.
> * **P2 BulkPage Multipath (Phase 23):** aead\_transport\_multipath\_striping\_and\_route\_failover, aead\_transport\_multipath\_one\_outstanding\_per\_stream, aead\_transport\_route\_failover\_replays\_identical\_inner\_packet, aead\_transport\_path\_epoch\_changes\_only\_on\_rekey, aead\_transport\_multipath\_respects\_global\_replay\_and\_byte\_windows; supporting integration/unit pins: aead\_p2\_main\_integration\_multipath\_eight\_streams, aead\_p2\_concurrent\_client\_and\_exportfs\_fixtures, aead\_p2\_route\_health\_updates\_mesh\_replica\_health\_without\_reclaim, aead\_transport\_multipath\_vertical\_tracer\_two\_streams, only\_two\_stage\_authenticated\_source\_change\_admits\_a\_route, receive\_detailed\_replay\_drops\_without\_moving\_the\_endpoint, route\_table\_is\_fixed\_capacity\_and\_health\_isolated\_from\_path\_epoch, route\_selection\_round\_robins\_new\_keys\_and\_respects\_affinity.
> * **P4A Pager Integrity Manifests and Recovery (Phase 25):** aead\_pager\_catches\_post\_ingress\_dram\_bit\_flip, aead\_pager\_manifest\_rejects\_wrong\_identity\_index\_or\_valid\_len, aead\_pager\_short\_tail\_digest\_covers\_canonical\_zero\_suffix, aead\_pager\_worker\_refetch\_runs\_outside\_trap\_context, aead\_pager\_corrupted\_ticket\_cannot\_retry\_unchanged, aead\_pager\_retiring\_generation\_mismatch\_fails\_closed, aead\_pager\_manifest\_overhead\_never\_exceeds\_msize; supporting scope pin: p4a\_scope\_excludes\_sparse\_lz4\_and\_migration.
> * **P5A Lease Correctness and Durable Sync (Phase 27):** aead\_lease\_exclusive\_grant\_and\_revoke\_roundtrip, aead\_lease\_ack\_validates\_tag\_kind\_qid\_generation\_and\_status, aead\_lease\_fenced\_write\_rejects\_stale\_client\_or\_generation, aead\_tsync\_success\_means\_exportvfs\_durable\_commit, aead\_lease\_revoke\_timeout\_never\_emits\_false\_success.
> * **P5B NVMe Burst Journal and Asynchronous Drain (Phase 28):** aead\_lease\_burst\_buffer\_flushes\_before\_revoke\_ack, aead\_burst\_rwrite\_waits\_for\_persistent\_local\_commit, aead\_burst\_stale\_generation\_never\_overwrites\_new\_owner, aead\_burst\_revoke\_timeout\_quarantines\_without\_false\_ack, aead\_burst\_crash\_recovers\_or\_quarantines\_every\_committed\_record, aead\_burst\_overlapping\_writes\_preserve\_order, aead\_burst\_sync\_close\_and\_ras\_surface\_sticky\_errors, aead\_burst\_capacity\_and\_backpressure\_are\_bounded; supporting vertical tracer: aead\_burst\_vertical\_tracer\_journal\_drain\_recovery\_stale.

### **A.3 Feature and Foundation Status Matrix (2026-12-23)**

| Item | Status | Landing phase |
| :---- | :---- | :---- |
| P0 optional Tversion/Rversion tails, bits 0..5 feature mask, intersection/dependency closure, legacy retry, required-feature mount policy, transcript absorption | Implemented P0 foundation; feature bits remain zero/disabled | P0 (Phase 21) |
| P0 exact Tlease\_revoke/Rlease\_ack bodies with strict checked num\_blocks \* 8 validation | Implemented in P0 | P0 (Phase 21) |
| P0 detailed ingress outcomes (stage, generation, lane, sequence, duplicate, payload-MAC) | Implemented P0 foundation | P0 (Phase 21) |
| P0 extension preservation boundary and callback pending-kind/ordered Control/idle-pump foundations | Implemented P0 foundation | P0 (Phase 21) |
| P0 monotonic timers, explicit datagram configuration, r9term-proto advisory skip | Implemented P0 foundation | P0 (Phase 21) |
| FEAT\_DATAGRAM\_WINDOW (bit 0) | Implemented as the negotiated P1 prerequisite bit; default policy/`IMPLEMENTED_FEATURES` remain zero so disabled unless explicitly selected; datagram transport semantics remain explicit `TransportConfig` configuration | P1 (Phase 22) |
| FEAT\_SACK\_NACK (bit 1), EXT\_SACK\_NACK (bit 8), standalone ACK opcodes 142/143 | Implemented in P1 behind explicit policy (`IMPLEMENTED_FEATURES = 0`, default mount/server masks zero; policy validation accepts known P1 bits with dependency prerequisites); legacy default unchanged; host gates green on `aead/integration` (owner port diff approval/main landing pending; q35 venue evidence outstanding) | P1 (Phase 22) |
| FEAT\_MULTIPATH (bit 2) | Implemented in P2 behind explicit policy (`IMPLEMENTED_FEATURES = 0`, default mount/server masks zero; policy validation accepts the known bit with `FEAT_DATAGRAM_WINDOW \| FEAT_SACK_NACK` prerequisites); legacy default unchanged; host gates green on `aead/integration` (owner port diff approval/main landing pending; q35 venue evidence outstanding) | P2 (Phase 23) |
| FEAT\_RAS\_CALLBACKS (bit 3), RAS callback opcodes 140/141 | Implemented in P3 feature-gated behind explicit policy (`IMPLEMENTED_FEATURES = 0`, default mount/server masks zero; legacy default unchanged); host gates green on `aead/integration` (owner port diff approval/main landing pending; q35 venue evidence outstanding) | P3 (Phase 24) |
| EXT\_OBINARY open-time producer subset (per-open format in `devmnt`/`exportfs`/`r9-9p`, binary `/dev/ras/events`, `/dev/ras/overflow`, versioned binary `/proc/<pid>/status`) | Implemented in P3; ASCII default unchanged; other Phase 19 `OBIN-01` general producers remain roadmap work and are not claimed current | P3 (Phase 24) |
| FEAT\_PAGE\_MANIFEST (bit 4), EXT\_PAGE\_MANIFEST (bit 9) | Implemented in P4A feature-gated behind explicit policy (`IMPLEMENTED_FEATURES = 0`, default mount/server masks zero; legacy default unchanged; host gates green on `aead/integration`; owner port diff approval/main landing pending; q35 venue evidence outstanding). Authority-bound manifests only via explicit `PageManifestCapability`; mount-specific `PageRefetcher` registration remains policy integration, arch recovery fails closed with `MemoryIntegrityMismatch` when no provider is installed, direct-frame integration is via `aead_loop`/`pager_bridge` APIs, and migration/sparse/LZ4 remain unchanged/out of scope | P4A (Phase 25) |
| NUMA-local allocation (no wire feature bit; firmware discovery + domain-aware `port::palloc` clean/dirty pools, local-first/remote fallback, origin-domain free, single-domain superpages, fault-local out-of-place materialization with in-place exclusion, no NIC-DMA placement) | Implemented in P4B as a local optimization; host gates green on `aead/integration` (synthetic ACPI/DT topology fixtures and simulated domains); owner port diff approval/main landing pending; q35 venue evidence outstanding | P4B (Phase 26) |
| FEAT\_BURST\_FENCED\_WRITES (bit 5), EXT\_LEASE\_FENCE (bit 7), Tsync/Rsync opcodes 144/145 | Implemented in P5A/P5B feature-gated behind explicit policy (`IMPLEMENTED_FEATURES = 0`, default mount/server masks zero; legacy peers fail closed on unknown mandatory bit 7; host gates green on `aead/integration`; owner port diff approval/main landing pending; q35 venue evidence outstanding). Covers fenced writes/Tsync, exclusive grant/revoke/downgrade, validated ACKs, dirty tracking/quiescing, dirty-close/revoke barriers, sticky writeback errors and RAS kind-5 telemetry, plus P5B local burst-journal synthetic `Twrite` under programmatic `MNT_BURST_BUFFER`, bounded asynchronous drain, crash recovery/quarantine, and privileged recovery proof-gated replay. Default/legacy paths remain unchanged | P5A (Phase 27), P5B (Phase 28) |
| NVMe burst journal and asynchronous drain | Implemented in P5B behind explicit policy: versioned 8 KiB block journal with alternating superblocks, flush/FUA propagation, journal-committed local `Rwrite` on `Mnt::write` under `MNT_BURST_BUFFER` plus valid ExclusiveWrite lease, bounded kproc drain with revoke-priority barriers, sticky errors/RAS kind-5/no wire `Tclunk` on failed close, crash scan/idempotent recovery, reclamation only after remote Durable Commit, and quarantined-range recovery via privileged `RecoveryInterface`. Host gates green on `aead/integration` with fault-injecting block-device models (default + scalar); owner port diff approval/main landing pending; q35 venue evidence outstanding; real hardware `#S`/NVMe power-cut GATE-VENUE outstanding. Honest limits: `MNT_BURST_BUFFER` is programmatic (`Mnt::set_mount_flags`/`attach_burst_buffer`), not yet wired through `namec` `mount(2)` flags; recovery is API-only, not a `#` device; `Tstream` writes remain synchronous; no P6 forwarding/sharding | P5B (Phase 28) |
| Rank-private checkpoint sharding | Not implemented | P6A (Phase 29) |
| I/O forwarding aggregation | Not implemented | P6C (Phase 30) |
| Shared-file reconstruction | Future work; requires separately locked manifest specification | P6B (future; no GSD phase assigned) |

**P1 status note.** `port::features::IMPLEMENTED_FEATURES` remains 0 after P1, and the default `FeaturePolicy` / `ServerFeaturePolicy` masks are zero so legacy sessions negotiate nothing new. `FeaturePolicy::validate` accepts the known P1 bits with dependency prerequisites (`FEAT_SACK_NACK` requires `FEAT_DATAGRAM_WINDOW`), so an explicit mount/server policy can negotiate them. P1 reliability state (retention, ACK/NACK handling, timers) is gated on negotiated `FEAT_SACK_NACK`; explicit datagram transport semantics remain configured through `TransportConfig` rather than inferred from the feature bit alone.

**P3 status note.** `port::features::IMPLEMENTED_FEATURES` remains 0 after P3 as well; the default policies stay zero and `FEAT_RAS_CALLBACKS` is enabled only by an explicit mount/server policy (policy validation accepts the known bit). RAS callback emission and dispatch are feature-gated on that negotiated bit. The binary `/dev/ras` devices and binary `/proc/<pid>/status` are current direct-device behavior selected through the open-time OBIN latch; they are not claimed for the wider set of Phase 19 `OBIN-01` producers.

**P4B status note.** NUMA is a local allocation optimization with no wire-negotiation bit. Host tests cover simulated two-domain allocator behavior, out-of-place/in-place fault placement, and parser fixtures for ACPI SRAT/SLIT and device-tree proximity properties; this does not claim live multi-domain hardware validation. q35 boot-to-rio venue evidence remains outstanding.

**P4A status note.** `IMPLEMENTED_FEATURES` remains 0 and `ServerFeaturePolicy::current()` advertises no P4A bit; manifests are enabled only by explicit mount/server policy and an explicit `PageManifestCapability`. Host gates cover copying and direct-frame ingress, in-place/out-of-place, full/short pages, wrong identity/index/valid_len, quarantine and bounded worker recovery, retiring-generation fail-closed cleanup, and msize accounting. Honest limits: the mount-specific `PageRefetcher` registration hook is policy integration (tests install a provider), architecture recovery fails closed with `MemoryIntegrityMismatch` when no provider is installed, and direct-frame manifest integration is provided through `aead_loop`/`pager_bridge` APIs. Migration, sparse-zero, and LZ4 paths are unchanged and outside this landing.

**P5A status note.** `IMPLEMENTED_FEATURES` remains 0 and `ServerFeaturePolicy::current()` advertises no P5A bit; `FEAT_BURST_FENCED_WRITES` and its `EXT_LEASE_FENCE`/`Tsync`/`Rsync` behavior are enabled only by explicit mount/server policy, and legacy sessions keep synchronous writes with no new TLV/opcode. Host gates cover exclusive grant/revoke and downgrade, ACK validation, stale/wrong-client/generation rejection, `ExportVfs::sync` durable commit semantics, dirty close and revoke barriers, no false `Tclunk`/`Rlease_ack`, sticky writeback errors and RAS kind-5 telemetry, and five-second timeout fencing. Honest limits: P5A itself tracks in-memory dirty ranges and barriers only; the P5B NVMe burst journal, `MNT_BURST_BUFFER`/journal-committed synthetic `Rwrite`, asynchronous drain worker, and persistent quarantine/recovery interface were not part of P5A and are now landed separately in P5B (Phase 28) under §7.2 and the P5B status note above. `r9-9p` mirrors the codecs and validation/handler hooks (including fence validation when an `EXT_LEASE_FENCE` is present and `Tsync` generation validation), not a kernel pager or journal; the kernel `devmnt`/`exportfs` paths enforce the negotiated-feature requirement that `Twrite`/non-empty `Tstream` data carries the fence and implement the full dirty-close/revoke barriers.

**P5B status note.** `IMPLEMENTED_FEATURES` remains 0 and `ServerFeaturePolicy::current()` advertises no P5B-specific bit; P5B reuses negotiated `FEAT_BURST_FENCED_WRITES` and additionally requires the programmatic `MNT_BURST_BUFFER` mount policy plus an attached `BurstBuffer` and a valid ExclusiveWrite lease. Default/legacy and un-attached mounts keep synchronous writes and unchanged behavior. Host gates (`port/tests/aead_p5b_burst.rs`, eight pins plus the vertical tracer) use fault-injecting block-device models for flush/FUA, hard-kill, partial/torn records, failures, capacity/backpressure, stale generations, revoke timeout, quarantine/recovery proof, and barriers. Honest limits: no real hardware `#S`/NVMe power-cut venue run (GATE-VENUE outstanding; `#S` exposes FLUSH and owns no journal semantics); `MNT_BURST_BUFFER` is programmatic via `Mnt::set_mount_flags`/`attach_burst_buffer` and not yet wired through `namec` `mount(2)` flags; recovery is a privileged Rust API (`RecoveryInterface`/`Mnt::burst_recovery_interface`), not a `#` device; the kproc drain worker is spawned through `kproc::spawn_burst_drain_worker`; local journaled completion applies to `Mnt::write` (`Twrite`), while `Tstream` writes remain synchronous. P6A checkpoint sharding and P6C I/O forwarding are not implemented or claimed by P5B.
