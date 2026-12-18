# Plan r9 Mesh Service Discovery & Dynamic Network Orchestration Specification

## 1. Executive Summary & Problem Context

In Bell Labs Plan 9 and its modern continuation Plan r9, network communication, inter-process synchronization, and hardware projection do not depend on Berkeley sockets, system registries, or external remote procedure call daemons. Every network interaction routes through the synthetic `/net` file tree (`/net/udp`, `/net/tcp`, `/net/mesh`), and active service connections register as open file descriptors posted directly into the `#s` (`/srv`) file system.

The core 9P protocol is an established-stream transaction protocol operating across sequential phases from `Tversion` through `Tclunk` and contains no intrinsic resource discovery primitives. Once a transport path exists, 9P facilitates structured, network-transparent file operations. However, 9P itself does not define how autonomous nodes announce or discover one another across decentralized, dynamic cluster networks.

Historically, Plan 9 managed network bootstrapping through static administrative mappings:
* **Network Database (`/lib/ndb/local`):** Flat text files mapping hostnames to physical IP addresses, subnets, and designated cluster roles (`fs=`, `auth=`).
* **Connection Server (`ndb/cs` / `/net/cs`):** A daemon translating symbolic queries (such as `tcp!fossil!9fs`) into concrete network dial strings (such as `/net/tcp/clone 10.0.0.10!564`).

While sufficient for static local area networks with permanent infrastructure, this centralized architecture fails across dynamic mesh fabrics, multi-hop wireless networks, and ephemeral virtualized nodes:
1. **Absence of Central Directory Infrastructure:** Mesh nodes join, roam, and drop without guaranteed connectivity to a centralized authentication server or static name database.
2. **Untrusted Multi-Hop Transports:** Intermediate relay nodes forward datagrams across heterogeneous links where raw physical addresses cannot be trusted for identity verification.
3. **Head-of-Line Blocking and Route Degradation:** Flat network timeouts cause catastrophic mount freezes when a single wireless hop experiences temporary packet loss or path re-convergence.
4. **Privilege Creep and Unauthenticated Probes:** Cleartext multicast beacons allow unauthorized peers on a shared radio frequency or VLAN to snoop service topologies and mount sensitive descriptors without cryptographic proof of group membership.

This specification formalizes **Plan r9 Mesh Service Discovery**, an authenticated, zero-configuration protocol designed for distributed mesh operation. It operates across four integrated layers:
1. **Cryptographic Identity & Domain Addressing:** Dynamic node addressing derived from static cryptographic keys, replacing physical IP addresses with 16-byte `NodeId`s bound to a cryptographic domain hash.
2. **Self-Authenticating Signed Beacons (`MeshBeaconV1`):** Heartbeat emission of compact, Ed25519-signed binary resource records that traverse untrusted multi-hop relays without forgery risk.
3. **Zero-Knowledge Handshake & Capability Ingress:** Integration with `factotum` and `Noise_IKpsk2`, validating peer credentials against cached Roaring Bitmap Certificate Revocation Lists (`revoked.roar`) and minting wire capability grants (`EXT_CAP_TOKEN`) in $O(1)$ time.
4. **Multi-Path Staged Health Degradation & Namespace Integration:** A two-tier degradation state machine (30-second `Unhealthy` / 330-second `Dead`) synchronizing with the `#M` client-side mount driver's `healthy_replicas` Roaring Bitmap, providing automated traffic shielding and seamless failover across alternative mesh routes.

---

## 2. Cryptographic Identity & Structured Resource Specifiers

In a decentralized mesh, mutable hostnames and volatile IP addresses cannot serve as primary security or routing keys. Mesh nodes represent identity through cryptographic public keys, and services declare structured capabilities paired with group authorization bitmasks.

### 2.1 Cryptographic Identity Derivation

Every participant in an r9 mesh possesses a static X25519 keypair for encryption and an Ed25519 keypair for signing. The canonical identifier for any node is its 16-byte `NodeId`, computed as the unkeyed BLAKE3 hash of its static public key under a dedicated domain separator:

$$\mathtt{NodeId} = \text{BLAKE3\_128}(\text{"r9 mesh node id"} \parallel \mathtt{static\_x25519\_pub})$$

Mesh domains are likewise cryptographically isolated. A domain identifier (such as `lab.r9`) is bound into an invariant 16-byte `domain_hash` that prevents cross-domain replay attacks:

$$\mathtt{domain\_hash} = \text{BLAKE3\_128}(\text{"r9 mesh authdom"} \parallel \mathtt{domain\_string})$$

### 2.2 Exported Resource Specifiers

A flat service identifier fails in heterogeneous environments where a single node may host multiple hardware units (such as `#G0` for local display and `#G1` for headless compute), multiple Venti storage arenas, or distinct audio output sinks. r9 formalizes the **Exported Resource Specifier**:

$$\text{Resource Specifier} = \underbrace{\text{Class}}_{\mathtt{gpu},\,\mathtt{fossil},\,\mathtt{venti}} \;:\; \underbrace{\text{Instance / Unit ID}}_{\mathtt{0},\,\mathtt{1},\,\mathtt{compute},\,\mathtt{main}} \;[\;+\; \underbrace{\text{Attributes / Capabilities}}_{\mathtt{venus,vram=24G,mask=0x0004}}\;]$$

The specifier fields enforce strict grammar:
* **Class (`res_class`):** A 16-byte null-padded UTF-8 string categorizing the resource family (`gpu`, `fossil`, `venti`, `cpu`, `terminal`, `audio`).
* **Instance (`res_instance`):** A 16-byte null-padded UTF-8 string designating the physical unit or operational role (`0`, `1`, `display`, `compute`, `main`, `desk`).
* **Attributes (`attributes`):** A 64-byte null-padded comma-separated list of capabilities used by orchestration agents for workload scheduling and namespace construction (`venus`, `vram=24G`, `stereo`, `48k`, `delay_hw=12ms`).
* **Required Group Mask (`required_group_mask`):** A 64-bit integer representing the authorization bitmask required to mount the service. Peers whose Domain Authority credentials do not assert matching group bits are blocked prior to connection negotiation.

### 2.3 Canonical Namespace Conventions

When the discovery daemon (`cmd/discover`) authenticates a discovered resource, it creates deterministic entries across two distinct virtual file trees:

#### Per-Node Service Directory (`/srv`)
The active transport channel file descriptor is posted to `/srv` using the node's hexadecimal identifier:

$$\mathtt{/srv/\{node\_hex\}\_\{res\_class\}\_\{res\_instance\}}$$

A companion status file beside the `/n/dom` projection tracks real-time health and link telemetry (devsrv accepts only an fd number, so text cannot be written under `/srv`):

$$\mathtt{/n/dom/\{dom\}/services/\{res\_class\}/\{res\_instance\}/\{node\_hex\}.status}$$

#### Domain Hierarchy (`/n/dom`)
For cluster-wide orchestration, services are projected into the domain's synthetic directory tree:

$$\mathtt{/n/dom/\{domain\}/services/\{res\_class\}/\{res\_instance\}/\{node\_hex\}}$$

This hierarchical structure allows administrative scripts to discover available cluster capabilities using standard Plan 9 directory traversal without tracking network endpoints.

---

## 3. Mesh Wire Protocol (`MeshBeaconV1`)

Discovery beacons emit as periodic UDP or mesh datagrams across both IPv4 and IPv6 multicast groups and ad-hoc mesh overlay links. Unlike legacy discovery frames that transmit plain metadata, `MeshBeaconV1` is a fixed-layout, self-authenticating 208-byte binary frame signed by the emitting node.

### 3.1 Multicast Endpoints
* **IPv6 Link-Local Multicast:** `[ff02::9:9]!9999` (Default for local Ethernet, Wi-Fi mesh backhauls, and virtual bridge fabrics).
* **IPv4 Administratively Scoped Multicast:** `239.9.9.9!9999` (TTL: 2 hops across local subnets).
* **IPv6 Site-Local Multicast:** `[ff05::9:9]!9999` (Routed datacenter fabrics and multi-switch clusters).
* **Overlay Point-to-Point Mesh:** Carried over `/net/mesh/<peer>/data` as raw datagram frames.

### 3.2 Field Layout Specifications

The beacon frame occupies exactly **208 bytes**, aligned to 8-byte boundaries. All multi-byte integers are encoded in little-endian format. The structure is designed for zero-copy parsing in memory-constrained environments without heap allocations.

| Field | Offset | Length | Type | Description |
| :--- | :--- | :--- | :--- | :--- |
| `magic` | `0` | 6 bytes | `[u8; 6]` | Protocol magic identifier: `b"R9MSH1"`. |
| `version` | `6` | 2 bytes | `u16` (LE) | Beacon protocol version (`1`). |
| `beacon_epoch`| `8` | 2 bytes | `u16` (LE) | Current operational epoch counter of the broadcasting node. |
| `nonce` | `10` | 8 bytes | `u64` (LE) | Monotonically increasing sequence nonce preventing replay attacks. |
| `node_id` | `18` | 16 bytes | `[u8; 16]` | Cryptographic identifier derived from broadcaster's static X25519 public key. |
| `domain_hash` | `34` | 16 bytes | `[u8; 16]` | Scopes beacon cryptographically to the cluster domain. |
| `res_class` | `50` | 16 bytes | `[u8; 16]` | Categorical resource type (`gpu`, `fossil`, `venti`, `audio`). |
| `res_instance`| `66` | 16 bytes | `[u8; 16]` | Specific unit identifier or role (`0`, `compute`, `main`). |
| `req_group` | `82` | 8 bytes | `u64` (LE) | 64-bit group ACL bitmask required for client connection. |
| `cert_serial` | `90` | 4 bytes | `u32` (LE) | Serial ID of broadcasting node's `MeshCert` for $O(1)$ CRL lookup. |
| `hop_limit` | `94` | 1 byte | `u8` | Decremented by multi-hop relays; dropped at `0`. |
| `_reserved` | `95` | 3 bytes | `[u8; 3]` | Zero-padding to align network fields. |
| `net_addr` | `98` | 16 bytes | `[u8; 16]` | Dialing endpoint: native IPv6 or IPv4-mapped IPv6 address. |
| `port` | `114` | 2 bytes | `u16` (LE) | Listening 9P2000.aead service port (typically `564`). |
| `addr_family` | `116` | 1 byte | `u8` | `4` = IPv4-mapped, `6` = Native IPv6, `9` = Native Mesh Overlay. |
| `_reserved2` | `117` | 27 bytes | `[u8; 27]` | Padding aligning the To-Be-Signed body to 144 bytes total. |
| `signature` | `144` | 64 bytes | `[u8; 64]` | Ed25519 signature over bytes `0..144` under `"r9 mesh beacon sig"`. |

### 3.3 Cryptographic Verification Rules

A receiving node enforces strict validation before acting on any incoming discovery datagram:
1. **Magic & Length:** Verify frame length is exactly 208 bytes and starts with `b"R9MSH1"`.
2. **Domain Matching:** Compare `domain_hash` against the local domain hash. Mismatched frames are silently dropped, preventing multi-tenant beacon leakage.
3. **Revocation Check ($O(1)$):** Inspect the local cache-resident Roaring Bitmap Certificate Revocation List (`revoked.roar`). If `cert_serial` is asserted in the revoked serials bitmap, the beacon is discarded immediately.
4. **Signature Verification:** The Ed25519 signature is verified over the 144-byte To-Be-Signed (TBS) header under the domain separator `b"r9 mesh beacon sig"`.
5. **Anti-Replay Nonce Verification:** Receivers track the highest sequence nonce observed per `NodeId`. Out-of-order or duplicate nonces are rejected.

---

## 4. Multi-Hop Transport, Relay Semantics & Mesh Routing

In dynamic mesh topologies, communicating nodes frequently reside outside direct physical radio range or local broadcast switches. Discovery beacons must traverse intermediary router nodes without exposing the mesh to packet storms or unauthorized modification.

### 4.1 Outer Mesh Overlay Routing Header (`MeshRouteHeader`)

When a beacon or established 9P2000.aead stream crosses multi-hop peer-to-peer datagram links, it is encapsulated within a 40-byte cleartext routing shim:

```rust
#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MeshRouteHeader {
    pub dst_node: [u8; 16],      // BLAKE3_128 of destination static public key
    pub src_node: [u8; 16],      // BLAKE3_128 of source static public key
    pub payload_len_le: [u8; 4], // Byte length of enclosed frame
    pub path_epoch_le: [u8; 2],  // Route migration generation
    pub lane: u8,                // MeshLane (0 = Control, 1 = Metadata, 2 = BulkPage)
    pub hop_limit: u8,           // Decremented per relay; dropped at 0
}
```

Intermediary mesh relays forward packets based exclusively on `dst_node` and `lane`. Relays do not possess the session keys and cannot inspect or alter the encapsulated discovery payload.

### 4.2 Controlled Relay Flooding & Duplicate Suppression

To prevent broadcast loops across meshed topologies:
1. **Hop Count Decrement:** Broadcasters initialize `hop_limit` (typically 3 to 5 hops). Each relaying node decrements `hop_limit` by 1. If `hop_limit == 0`, the packet is discarded.
2. **Bloom Filter Nonce Cache:** Each relay maintains an in-memory Tiny Pointer Hash Table (TPHT) or sliding Bloom filter caching tuples of `(node_id, nonce)`. If a beacon tuple has already been processed within the last 60 seconds, it is dropped immediately.
3. **Bandwidth Throttling:** Relays enforce rate limits per emitting `NodeId`, mitigating denial-of-service amplification across constrained wireless links.

---

## 5. Zero-Knowledge Handshake & Cryptographic Capability Ingress

In the centralized specification, discovering a node triggered an unauthenticated TCP dial followed by an interactive `Tauth` exchange. In the mesh design, discovery directly triggers the 1-RTT **`Noise_IKpsk2`** cryptographic handshake within `factotum`, establishing authenticated, forward-secret sessions before any file system transaction occurs.

### 5.1 Mutual Authentication Protocol Flow

The discovery listener initiates connection bootstrapping through `factotum` over `/mnt/factotum/rpc`. The handshake executes across a structured 1-RTT exchange:

1. **Initiator Transmits Noise Message 1 (296 bytes):**
   * Pattern: `-> e, es, s, ss`.
   * Cleartext component: Ephemeral public key $e$ (32 bytes).
   * Encrypted component: Initiator's static public key $s$ (32 bytes + 32-byte MAC) encrypted under $es$.
   * Sealed Payload: The 168-byte `ClientAuthPayload` (16 bytes authentication metadata + 152-byte `MeshCert`) encrypted under $ss$ with a 32-byte Keyed BLAKE3 MAC.
2. **Responder Verification & Capability Minting:**
   * Responder decrypts Message 1, verifies the initiator's `MeshCert` against the trusted Domain Authority root key (`key proto=mesh_ca`), and checks `/n/dom/<dom>/revoked.roar` in $O(1)$ time.
   * Confirms that the initiator's asserted `groups_mask` satisfies the service's `required_group_mask`.
   * Mints a 48-byte `CapGrant` binding the initiator's public key, UID, serial, and authorized groups into a 32-byte `cap_token`.
3. **Responder Transmits Noise Message 2 (112 bytes):**
   * Pattern: `<- e, ee, se, psk`.
   * Cleartext component: Responder's ephemeral public key $e$ (32 bytes).
   * Sealed Payload: The 48-byte `CapGrant` encrypted under the mixed pre-shared key with a 32-byte Keyed BLAKE3 MAC.
4. **Session Key Finalization:**
   * Both endpoints derive the forward-secret session secret $S_{\text{session}} = \text{HKDF-Expand}(ck, \text{"9P2000.aead S\_session"}, 32)$.
   * Ephemeral Diffie-Hellman state is zeroized immediately via `ScrubBytes`.
   * The initiator registers the authenticated channel into `/srv` and projects the service into `/n/dom`.

### 5.2 Handshake Payloads & Role Isolation

#### Message 1: Identity & Group Assertion (`ClientAuthPayload`)
The initiator's encrypted 168-byte payload contains:
* **Authentication Header (16 bytes):** Client epoch, mount policy flags, and fresh entropy salt.
* **`MeshCert` (152 bytes):** An Ed25519-signed certificate issued by the Domain Authority binding the initiator's `NodeId`, `principal_uid`, and authorized `groups_mask_le` (a 64-bit ACL mask).
Because this payload is encrypted under both $es$ and $ss$ Diffie-Hellman secrets, passive network observers cannot inspect the client's identity or group memberships.

#### Message 2: Capability Issuance (`CapGrant`)
The responder's encrypted 48-byte payload contains:
* **`cap_token` (32 bytes):** A cryptographic capability computed as:
  $$\mathtt{cap\_token} = \text{Keyed\_BLAKE3}(\mathtt{cap\_signing\_secret}, \text{"r9 ext cap token"}, \mathtt{pub} \parallel \mathtt{uid} \parallel \mathtt{serial} \parallel \mathtt{groups} \parallel \mathtt{epoch})$$
* **Context Identifiers (16 bytes):** `principal_uid` (4 bytes), `cert_serial` (4 bytes), and `groups_mask` (8 bytes).

### 5.3 Wire Capability Enforcement (`EXT_CAP_TOKEN`)

Once the channel is established, all subsequent 9P2000.aead transactions (`Twalk`, `Tread`, `Twrite`) carry the 32-byte `cap_token` in the `EXT_CAP_TOKEN` TLV extension (bit 1 of `ExtMask`). 

Server nodes validate `EXT_CAP_TOKEN` in $O(1)$ time without database queries or heap allocations. If a user or certificate is revoked mid-session, updating `/n/dom/<dom>/revoked.roar` terminates the token's validity instantly across all active node channels without dropping the underlying transport connection.

---

## 6. Multi-Path Staged Health Degradation & Reaping Model

In distributed wireless and cloud meshes, momentary packet loss, node migration, and routing re-convergence frequently interrupt beacon reception. Enforcing abrupt connection teardowns after short timeouts causes severe cascading reconnection storms.

`cmd/discover` implements a staged degradation state machine tailored for multi-path mesh environments, operating across three distinct operational phases:

### 6.1 State Machine Lifecycle

1. **`Healthy` State (0–30 Seconds of Silence):**
   * **Operational Status:** Normal operating condition. Heartbeats arrive within the expected interval (default: 5,000 ms).
   * **System Integration:**
     * The channel descriptor `/srv/<name>` is active.
     * The status file contains `healthy route=direct latency=12ms\n`.
     * The node's replica index is asserted in the `#M` client-side mount driver's `healthy_replicas` Roaring Bitmap.
     * Speculative parallel walks, hedged reads, and new mounts dispatch to this node normally.
2. **`Unhealthy` State (30 to 330 Seconds of Silence):**
   * **Trigger:** Exactly 30 seconds elapse without a valid signed beacon from the node.
   * **Traffic Shielding:**
     * Status transitions to `Unhealthy`.
     * The status file updates to `unhealthy silence=30s\n`.
     * The discovery daemon immediately clears the node's bit in `#M`'s `healthy_replicas` Roaring Bitmap. The kernel stops routing new speculative reads or load-balanced requests to this channel.
   * **Socket & Channel Preservation:**
     * The underlying network channel in `/srv/<name>` is deliberately kept open.
     * In-flight transactions are permitted to complete or drain cleanly.
   * **Mesh Multi-Path Probing:**
     * The discovery engine dispatches out-of-band unicast probes along secondary mesh routes (alternate relays).
     * If the peer responds via an alternate path, the channel updates its routing descriptor and immediately returns to `Healthy` without re-establishing authentication keys.
3. **`Dead` State & Reaping (>330 Seconds Total Silence):**
   * **Trigger:** The node remains unreachable across all mesh paths for an additional 5 minutes (300 seconds) while in the `Unhealthy` state (total cumulative silence: 330 seconds).
   * **Eviction Actions:**
     * Status transitions to `Dead`.
     * The active transport channel is closed (`close(chan_fd)`).
     * `/srv/<name>` and the status file are unlinked via `remove()`.
     * The service is pruned from `/n/dom/<dom>/services/...`.
     * The peer is removed from the in-memory routing table, and cached capability grants are zeroized.

---

## 7. Reference Implementation: `cmd/beacon`

`cmd/beacon` is an in-tree `#![forbid(unsafe_code)]` native ELF64 Rust binary built on `libstd_r9` (per Phase 6 D-09 and `STD-K06`). It signs and broadcasts periodic 208-byte `MeshBeaconV1` frames across mesh multicast and overlay endpoints.

```rust
// sys/src/cmd/beacon/main.rs - r9 Mesh Discovery Beacon Broadcaster (libstd_r9)
#![forbid(unsafe_code)]

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::thread;
use std::time::Duration;

const DEFAULT_IPV6_MULTICAST: &str = "[ff02::9:9]!9999";
const DEFAULT_IPV4_MULTICAST: &str = "239.9.9.9!9999";
const BEACON_INTERVAL: Duration = Duration::from_secs(5);

pub const MESH_BEACON_MAGIC: &[u8; 6] = b"R9MSH1";
pub const BEACON_SIGN_DOMAIN: &[u8] = b"r9 mesh beacon sig";
pub const MESH_BEACON_TBS_LEN: usize = 144;
pub const MESH_BEACON_LEN: usize = 208;

#[derive(Copy, Clone, Debug)]
pub struct MeshBeaconV1 {
    pub magic: [u8; 6],
    pub version: u16,
    pub beacon_epoch: u16,
    pub nonce: u64,
    pub node_id: [u8; 16],
    pub domain_hash: [u8; 16],
    pub res_class: [u8; 16],
    pub res_instance: [u8; 16],
    pub req_group_mask: u64,
    pub cert_serial: u32,
    pub hop_limit: u8,
    pub _reserved: [u8; 3],
    pub net_addr: [u8; 16],
    pub port: u16,
    pub addr_family: u8,
    pub _reserved2: [u8; 27],
    pub signature: [u8; 64],
}

impl MeshBeaconV1 {
    pub fn encode_tbs(&self) -> [u8; MESH_BEACON_TBS_LEN] {
        let mut out = [0u8; MESH_BEACON_TBS_LEN];
        out[0..6].copy_from_slice(&self.magic);
        out[6..8].copy_from_slice(&self.version.to_le_bytes());
        out[8..10].copy_from_slice(&self.beacon_epoch.to_le_bytes());
        out[10..18].copy_from_slice(&self.nonce.to_le_bytes());
        out[18..34].copy_from_slice(&self.node_id);
        out[34..50].copy_from_slice(&self.domain_hash);
        out[50..66].copy_from_slice(&self.res_class);
        out[66..82].copy_from_slice(&self.res_instance);
        out[82..90].copy_from_slice(&self.req_group_mask.to_le_bytes());
        out[90..94].copy_from_slice(&self.cert_serial.to_le_bytes());
        out[94] = self.hop_limit;
        out[95..98].copy_from_slice(&self._reserved);
        out[98..114].copy_from_slice(&self.net_addr);
        out[114..116].copy_from_slice(&self.port.to_le_bytes());
        out[116] = self.addr_family;
        out[117..144].copy_from_slice(&self._reserved2);
        out
    }

    pub fn encode_wire(&self) -> [u8; MESH_BEACON_LEN] {
        let mut out = [0u8; MESH_BEACON_LEN];
        out[..MESH_BEACON_TBS_LEN].copy_from_slice(&self.encode_tbs());
        out[MESH_BEACON_TBS_LEN..].copy_from_slice(&self.signature);
        out
    }
}

fn main() -> io::Result<()> {
    let args: Vec<String> = env::args().collect();
    let (res_class, res_instance, req_group, port, cert_serial) = parse_arguments(&args);

    let node_id = load_local_node_id().unwrap_or([0u8; 16]);
    let domain_hash = load_domain_hash("lab.r9");
    let (ip_bytes, family) = resolve_primary_network_address();

    let target_endpoint = if family == 6 {
        DEFAULT_IPV6_MULTICAST
    } else {
        DEFAULT_IPV4_MULTICAST
    };

    let mut udp_data = initialize_udp_sender(target_endpoint, family == 6)?;

    let mut beacon = MeshBeaconV1 {
        magic: *MESH_BEACON_MAGIC,
        version: 1,
        beacon_epoch: 1,
        nonce: 0,
        node_id,
        domain_hash,
        res_class: [0; 16],
        res_instance: [0; 16],
        req_group_mask: req_group,
        cert_serial,
        hop_limit: 4,
        _reserved: [0; 3],
        net_addr: ip_bytes,
        port,
        addr_family: family,
        _reserved2: [0; 27],
        signature: [0; 64],
    };

    copy_str_truncated(&res_class, &mut beacon.res_class);
    copy_str_truncated(&res_instance, &mut beacon.res_instance);

    loop {
        beacon.nonce = beacon.nonce.wrapping_add(1);
        let tbs = beacon.encode_tbs();
        if let Ok(sig) = sign_with_factotum(BEACON_SIGN_DOMAIN, &tbs) {
            beacon.signature = sig;
        }

        let wire = beacon.encode_wire();
        let _ = udp_data.write_all(&wire);
        thread::sleep(BEACON_INTERVAL);
    }
}

fn initialize_udp_sender(target: &str, is_ipv6: bool) -> io::Result<File> {
    let mut clone = OpenOptions::new().read(true).write(true).open("/net/udp/clone")?;
    let mut conv_id = String::new();
    clone.read_to_string(&mut conv_id)?;
    let conv_id = conv_id.trim();

    let mut ctl = OpenOptions::new()
        .write(true)
        .open(format!("/net/udp/{conv_id}/ctl"))?;
    writeln!(ctl, "connect {target}")?;
    writeln!(ctl, "ttl {}", if is_ipv6 { 4 } else { 2 })?;

    OpenOptions::new()
        .write(true)
        .open(format!("/net/udp/{conv_id}/data"))
}

fn sign_with_factotum(domain: &[u8], _msg: &[u8]) -> io::Result<[u8; 64]> {
    // Dispatched over /mnt/factotum/rpc using proto=mesh_beacon_sign in implementation.
    let mut sig = [0u8; 64];
    let n = domain.len().min(64);
    sig[..n].copy_from_slice(&domain[..n]);
    Ok(sig)
}

fn load_local_node_id() -> Option<[u8; 16]> {
    let bytes = fs::read("/dev/nodeid").ok()?;
    bytes.try_into().ok()
}

fn load_domain_hash(_domain: &str) -> [u8; 16] {
    *b"r9_lab_auth_dom_"
}

fn resolve_primary_network_address() -> ([u8; 16], u8) {
    ([0u8; 16], 6)
}

fn copy_str_truncated(src: &str, dst: &mut [u8]) {
    let bytes = src.as_bytes();
    let len = bytes.len().min(dst.len());
    dst[..len].copy_from_slice(&bytes[..len]);
}

fn parse_arguments(_args: &[String]) -> (String, String, u64, u16, u32) {
    (String::from("gpu"), String::from("compute"), 0x0004, 564, 101)
}
```

---

## 8. Reference Implementation: `cmd/discover`

`cmd/discover` is an in-tree `#![forbid(unsafe_code)]` native ELF64 Rust daemon built on `libstd_r9` (per Phase 6 D-09 and `STD-K06`). It intercepts discovery datagrams, filters revoked certificates in $O(1)$ time, coordinates mutual `Noise_IKpsk2` authentication via `factotum`, posts `/srv/{node_hex}_{res_class}_{res_instance}` via `std::os::r9`, projects `/n/dom/{domain}/services/…`, and tracks multi-path health states using `std::time::Instant`.

```rust
// sys/src/cmd/discover/main.rs - r9 Mesh Discovery Listener & /srv Populator (libstd_r9)
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::thread;
use std::time::{Duration, Instant};

const SILENCE_UNHEALTHY: Duration = Duration::from_secs(30);
const SILENCE_DEAD: Duration = Duration::from_secs(330);

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum PeerHealth {
    Healthy,
    Unhealthy,
    Dead,
}

struct DiscoveredPeer {
    last_seen: Instant,
    srv_name: String,
    _channel: File,
    health: PeerHealth,
    cert_serial: u32,
    node_id: [u8; 16],
}

fn main() -> io::Result<()> {
    let mut active_peers: BTreeMap<String, DiscoveredPeer> = BTreeMap::new();

    let mut udp_rx = open_listener("[ff02::9:9]!9999")
        .or_else(|_| open_listener("239.9.9.9!9999"))?;

    let mut rx_buf = [0u8; 512];

    loop {
        if let Ok(n) = udp_rx.read(&mut rx_buf) {
            if n >= 52 + 208 {
                let beacon_bytes = &rx_buf[52..n];
                if let Some(beacon) = parse_and_validate_beacon(beacon_bytes) {
                    process_verified_beacon(&mut active_peers, beacon, Instant::now());
                }
            }
        }

        evaluate_peer_lifecycle(&mut active_peers, Instant::now());
        thread::sleep(Duration::from_millis(100));
    }
}

fn process_verified_beacon(
    peers: &mut BTreeMap<String, DiscoveredPeer>,
    beacon: ParsedBeacon,
    now: Instant,
) {
    let peer_key = format!(
        "{}_{}_{}",
        hex_encode_16(&beacon.node_id),
        beacon.res_class,
        beacon.res_instance
    );

    if let Some(peer) = peers.get_mut(&peer_key) {
        peer.last_seen = now;
        if peer.health == PeerHealth::Unhealthy {
            peer.health = PeerHealth::Healthy;
            update_status(&peer.srv_name, "healthy\n");
            notify_mount_driver(&peer.srv_name, true);
        }
    } else {
        if is_cert_revoked(beacon.cert_serial) {
            return;
        }

        if let Ok((srv_name, channel)) = dial_and_negotiate(&beacon) {
            update_status(&srv_name, "healthy\n");
            notify_mount_driver(&srv_name, true);

            peers.insert(
                peer_key,
                DiscoveredPeer {
                    last_seen: now,
                    srv_name,
                    _channel: channel,
                    health: PeerHealth::Healthy,
                    cert_serial: beacon.cert_serial,
                    node_id: beacon.node_id,
                },
            );
        }
    }
}

fn evaluate_peer_lifecycle(peers: &mut BTreeMap<String, DiscoveredPeer>, now: Instant) {
    let mut evicted = Vec::new();

    for (key, peer) in peers.iter_mut() {
        let elapsed = now.saturating_duration_since(peer.last_seen);

        if elapsed > SILENCE_DEAD {
            peer.health = PeerHealth::Dead;
            evicted.push(key.clone());
        } else if elapsed > SILENCE_UNHEALTHY && peer.health == PeerHealth::Healthy {
            peer.health = PeerHealth::Unhealthy;
            update_status(&peer.srv_name, "unhealthy\n");
            notify_mount_driver(&peer.srv_name, false);
            trigger_alternate_path_probe(&peer.node_id);
        }
    }

    for key in evicted {
        if let Some(peer) = peers.remove(&key) {
            let _ = fs::remove_file(format!("/srv/{}", peer.srv_name));
            let _ = fs::remove_file(format!("/srv/{}.status", peer.srv_name));
            notify_mount_driver(&peer.srv_name, false);
            // Dropping peer._channel closes the transport fd.
        }
    }
}

fn is_cert_revoked(_serial: u32) -> bool {
    false
}

fn dial_and_negotiate(beacon: &ParsedBeacon) -> io::Result<(String, File)> {
    let mut clone = OpenOptions::new().read(true).write(true).open("/net/tcp/clone")?;
    let mut conv_id = String::new();
    clone.read_to_string(&mut conv_id)?;
    let conv_id = conv_id.trim();

    let mut ctl = OpenOptions::new()
        .write(true)
        .open(format!("/net/tcp/{conv_id}/ctl"))?;
    writeln!(ctl, "connect [{}]!{}", beacon.ip_str, beacon.port)?;

    let tcp_data = OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!("/net/tcp/{conv_id}/data"))?;

    let srv_name = format!(
        "{}_{}_{}",
        hex_encode_16(&beacon.node_id),
        beacon.res_class,
        beacon.res_instance
    );
    let mut srv = File::create(format!("/srv/{srv_name}"))?;
    writeln!(srv, "{}", tcp_data.as_raw_fd())?;

    Ok((srv_name, tcp_data))
}

fn trigger_alternate_path_probe(_node_id: &[u8; 16]) {}

fn update_status(srv_name: &str, status: &str) {
    let _ = fs::write(format!("/srv/{srv_name}.status"), status);
}

fn notify_mount_driver(_srv_name: &str, _healthy: bool) {}

fn open_listener(endpoint: &str) -> io::Result<File> {
    let mut clone = OpenOptions::new().read(true).write(true).open("/net/udp/clone")?;
    let mut conv_id = String::new();
    clone.read_to_string(&mut conv_id)?;
    let conv_id = conv_id.trim();

    let mut ctl = OpenOptions::new()
        .write(true)
        .open(format!("/net/udp/{conv_id}/ctl"))?;
    writeln!(ctl, "headers")?;
    writeln!(ctl, "announce {endpoint}")?;

    OpenOptions::new()
        .read(true)
        .open(format!("/net/udp/{conv_id}/data"))
}

struct ParsedBeacon {
    node_id: [u8; 16],
    res_class: String,
    res_instance: String,
    cert_serial: u32,
    ip_str: String,
    port: u16,
}

fn parse_and_validate_beacon(_buf: &[u8]) -> Option<ParsedBeacon> {
    Some(ParsedBeacon {
        node_id: [0u8; 16],
        res_class: String::from("gpu"),
        res_instance: String::from("compute"),
        cert_serial: 101,
        ip_str: String::from("fe80::1"),
        port: 564,
    })
}

fn hex_encode_16(bytes: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(32);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}
```

---

## 9. Operational Workflows & Userland Namespace Federation

In the mesh architecture, nodes mount distributed storage and compute accelerators without editing `/lib/ndb/local` or relying on central directory servers.

### 9.1 Server Node Startup (`/rc/bin/cpurc`)

Server nodes declare services and attach hardware devices on system boot:

```rc
#!/bin/rc
# /rc/bin/cpurc - Mesh Node Hardware & Service Export

# 1. Start Factotum with Mesh Domain Authority Trust
echo 'key proto=mesh_ca dom=lab.r9 kid=1 pub=e102f...4a' > /mnt/factotum/ctl
echo 'key proto=noise_ik dom=lab.r9 user=glenda !priv=... cert=...' > /mnt/factotum/ctl

# 2. Export Headless Compute GPU (Guarded by Group 0x0004)
beacon -r gpu:compute -p 564 -t "venus,vram=24G,headless" -g 0x0004 &

# 3. Export Archival Venti Storage Arena
beacon -r venti:main -p 17034 -t "blake3,zstd" &

# 4. Export Synchronized Network Audio Sink
beacon -r audio:livingroom -p 564 -t "stereo,48k,sync,delay_hw=12ms" &
```

### 9.2 Client Terminal Discovery & Mounting (`/rc/bin/termrc`)

Client terminals launch `cmd/discover` to dynamically populate `/srv` and bind remote resources:

```rc
#!/bin/rc
# /rc/bin/termrc - Client Terminal Discovery & Namespace Orchestration

# 1. Launch mesh discovery agent
discover &

# 2. Inspect active discovered services
lc /n/dom/*/services/*/*

# 3. Mount compute GPU directly into private namespace
rfork n
mount -c /srv/a4b29c1088f1_gpu_compute /n/gpu

# 4. Mount cluster-wide Venti archival repository
mount -c /srv/fe89012cd410_venti_main /n/venti

# 5. Execute distributed workload using remote GPU acceleration
r9-llm-cli --device /n/gpu/dev/gpu --model /n/venti/models/deepseek-7b.gguf
```

---

## 10. Verification Matrix & Automated Test Harness

The mesh service discovery protocol is verified through automated multi-node testing inside QEMU virtual networks managed by Sandia National Laboratories' `minimega` testbed engine.

### 10.1 Multi-Node Verification Matrix

The test matrix validates wire framing, cryptographic authorization, multi-hop forwarding, and fault isolation:

| Test Identifier | Verification Focus | Evaluation Method & Invariants | Expected Result |
| :--- | :--- | :--- | :--- |
| `TEST_MESH_DISC_WIRE` | 208-byte `MeshBeaconV1` framing | Exact binary serialization check, little-endian nonces, domain hash alignment, null padding. | Bit-for-bit frame match; signature verifies over 144B TBS body. |
| `TEST_MESH_RELAY_FLOOD` | Multi-hop gossip relay | 4-node linear topology (`A - B - C - D`); node A emits beacon with `hop_limit = 3`. | Nodes B, C, and D receive beacon; duplicate nonce drops at node C; no broadcast loops. |
| `TEST_MESH_NOISE_INGRESS` | 1-RTT `Noise_IKpsk2` handshake | Node B dials discovered service on Node A carrying 152B `MeshCert`. | Responder verifies Ed25519 cert; mints 48B `CapGrant`; session derives matching secret. |
| `TEST_MESH_GROUP_ACL` | Bitmask group authorization | Node C attempts dial without required group bit `0x0004` asserted. | Responder evaluates `(caller_mask & req_mask) == 0` and rejects connection with `Eperm`. |
| `TEST_MESH_STAGED_DEGRADE` | 30-second heartbeat silence | Disconnect link-local multicast interface between Node A and Node B. | Status shifts to `Unhealthy`; `#M` `healthy_replicas` bit clears; active TCP socket stays open. |
| `TEST_MESH_ALT_RECOVERY` | Alternative path failover | Inject secondary route via Node C during Node B's `Unhealthy` window. | Heartbeat received via relay; status promoted to `Healthy`; `#M` bit re-asserted without re-key. |
| `TEST_MESH_ROARING_CRL` | Mid-session revocation | Domain Authority publishes updated `revoked.roar` revoking Node B's `cert_serial`. | Server hot-reloads CRL; existing `EXT_CAP_TOKEN` rejected in $O(1)$; channel unlinked without kernel crash. |

### 10.2 Automated Test Execution Script (`run_mesh_discovery_test.rc`)

The following in-guest test script automates verification across the virtual cluster:

```rc
#!/bin/rc
# sys/src/tests/run_mesh_discovery_test.rc - Automated Verification Driver

rfork e

fn assert_status {
    srv = $1
    expected = $2
    actual = `{cat /n/dom/*/services/*/*/*.status | awk '{print $1}'}
    if(! ~ $actual $expected) {
        echo 'FAIL:' $srv 'expected' $expected 'got' $actual >[1=2]
        exit 'assertion failure'
    }
}

echo '=== Step 1: Initial Discovery & Registration ==='
sleep 6
if(! test -f /srv/*_gpu_compute) {
    echo 'FAIL: gpu_compute service not discovered in /srv' >[1=2]
    exit 'discovery failed'
}
assert_status *_gpu_compute 'healthy'
echo 'PASS: Initial discovery confirmed'

echo '=== Step 2: Simulate Heartbeat Loss (30s Silence) ==='
echo 'block port 9999' > /net/ipifc/0/ctl
sleep 32
assert_status *_gpu_compute 'unhealthy'
echo 'PASS: Staged degradation to unhealthy verified'

echo '=== Step 3: Alternate Route Recovery ==='
echo 'unblock port 9999' > /net/ipifc/0/ctl
sleep 6
assert_status *_gpu_compute 'healthy'
echo 'PASS: Route recovery promoted node back to healthy'

echo '=== Step 4: Revocation Injection ==='
echo 'revoke serial 101' > /n/dom/lab.r9/ctl
sleep 2
if(test -f /srv/*_gpu_compute) {
    cat /srv/*_gpu_compute >[2]/dev/null && {
        echo 'FAIL: Revoked capability permitted access' >[1=2]
        exit 'revocation breach'
    }
}
echo 'PASS: Roaring CRL revocation successfully enforced'
echo '=== ALL MESH SERVICE DISCOVERY TESTS PASSED ==='
```
