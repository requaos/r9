# Plan r9 Mesh Permissions, Cluster Topology & Automated Test Specification

## Automated Verification Harness for Distributed Fossil, Venti, 9P2000.aead, and Multi-Domain Mesh Security Using minimega

---

## 1. Executive Overview & Testbed Architecture

This specification formalizes the **cryptographic permissions hierarchy, multi-hop mesh network topology, and automated verification suite** for the **Plan r9** distributed operating system. In traditional Plan 9 installations, security and authentication are rooted in centralized assumptions: a single authoritative file server evaluates user and group privileges through a plain-text database (`/adm/users`), and cluster nodes establish unencrypted or point-to-point connections across trusted local-area fabrics. 

Plan r9 re-architects this model into a **cryptographically authenticated, partition-tolerant distributed mesh**. Within the r9 mesh:
* **Decentralized Cryptographic Identity:** Security principals are identified by dense 32-bit unique integers (`principal_uid`) bound to 16-byte cryptographic node addresses (`NodeId`), eliminating centralized directory servers.
* **Compact Binary Certificates (`MeshCert`):** Group memberships, role privileges, and volume authorizations are encapsulated within fixed-layout, 152-byte Ed25519-signed binary credentials.
* **Constant-Time Revocation via Roaring Bitmaps (`revoked.roar`):** Dynamic invalidations and deprovisioning operations propagate via domain-scoped Roaring Bitmap Certificate Revocation Lists (CRLs), enabling constant-time $\mathcal{O}(1)$ revocation checks on both connection ingress and active capability sessions.
* **Zero-Knowledge Wire Ingress (`Noise_IKpsk2`):** Asymmetric channel establishment occurs through a 1-RTT mutual handshake that conceals client identities and group bitmasks from passive observers behind ephemeral-static and static-static Diffie-Hellman layers.
* **Per-Transaction Capability Enforcement (`EXT_CAP_TOKEN`):** Multi-user pooled transport channels enforce discretionary file access through 32-byte Keyed BLAKE3 capability grants validated on every wire transaction without round-trips to storage administrators.

To rigorously evaluate these distributed primitives under reproducible, multi-node network conditions without requiring physical hardware clusters, the verification testbed leverages **minimega** (Sandia National Laboratories). The testbed emulates heterogeneous node roles—including storage servers, CAS arenas, stateless compute instances, interactive graphical terminals, and dedicated Domain Authorities—interconnected via multi-hop mesh routing links.

### Multi-Tier Mesh Testbed Hierarchy

The virtualized cluster is partitioned into three functional tiers interconnected via multi-hop mesh routing links:

1. **Terminal and Interaction Tier:**
   * Nodes: `term01` (Larry) and `term02` (Moe).
   * Interfaces: VirtIO-GPU (#G Venus) for accelerated rasterization and synthetic audio endpoints (#A).
   * Addressing: Cryptographic NodeIds communicating over `/net/mesh` multi-hop overlays.
2. **Compute and Authority Tier:**
   * Nodes: `cpu01` (`larry`), `cpu02` (`curly`), `cpu03` (`moe`), `cpu04` (`bob`), `cpu05` (`eve`), `cpu06` (`alice`), and `da01` (`dan`).
   * Protocol: 9P2000.aead wire protocol across logical lanes (`MeshLane::Control`, `Metadata`, and `BulkPage`).
   * Security Ingress: Encrypted `Noise_IKpsk2` handshakes and per-transaction `EXT_CAP_TOKEN` capability grants.
3. **Storage and Content-Addressed Arena Tier:**
   * Nodes: `fossil01` (primary mutable file server) and CAS storage nodes `venti01`, `venti02`, and `venti03`.
   * Protocol: 9P2000.aead paired with the Venti block protocol (Zstd Level 3 compression and BLAKE3 hashing).
   * Data Integrity: 128-bit `StatelessCap` verification and generational seqlock slabs (`ds/src/slab.rs`).

---

## 2. Distributed Node Roles & minimega Mesh Emulation Configuration

The emulation harness deploys twelve virtual instances spanning five specialized operational roles. Virtual machines communicate over simulated network interfaces bridged into an ad-hoc mesh fabric supporting broadcast beaconing, peer-to-peer stream channels, and multi-hop datagram transit.

### 2.1 Machine Role Definitions

1. **Storage File Server (`fossil01`):** Serves as the mutable root file system for the mesh domain (`lab.r9`). Mounts raw storage slabs, runs the multi-lane `exportfs` server, checks discretionary 9P mode bits against incoming capability tokens, coordinates distributed read and write cache leases, and commits periodic snapshots.
2. **Content-Addressed Storage Nodes (`venti01`, `venti02`, `venti03`):** Maintain immutable append-only CAS arenas. Super-blocks are indexed by in-memory Tiny Pointer Hash Tables (TPHT) and accessed via 36-byte volume-scoped `StatelessCap` tokens, requiring zero server-side FID state.
3. **Stateless Compute Nodes (`cpu01` to `cpu06`):** Diskless compute instances booted from a minimal ramdisk (`r9-bootproto.cpio`). They mount storage over `9P2000.aead`, execute user processes in hardware-isolated namespaces, and run local `factotum` instances for cryptographic key management.
4. **Interactive Terminal Nodes (`term01`, `term02`):** Run the native `rio` window manager, GUI text engines (`r9-frame`), and vector drawing primitives (`r9-draw`) accelerated via VirtIO-GPU (#G Venus). Used to verify multi-domain namespace isolation and graphical chat thread privacy.
5. **Domain Authority Node (`da01`):** Operates the administrative tooling (`domctl`), holds the root and delegated domain signing keypairs, mints `MeshCert` credentials, maintains the domain registry, and issues signed Roaring Bitmap CRLs (`revoked.roar`).

### 2.2 Declarative minimega Configuration (`cluster_topology.mm`)

The following declarative script initializes virtual networks, provisions machine resources, maps direct VirtIO devices, and boots the twelve-node cluster:

```text
# minimega v2.x cluster deployment script for Plan r9 Mesh
# Target: 1x Fossil, 3x Venti, 6x Compute, 2x Terminal, 1x Domain Authority

# -----------------------------------------------------------------------------
# 1. Virtual Mesh Fabric Configuration
# -----------------------------------------------------------------------------
# VLAN 10: Backend Storage Fabric (Fossil <-> Venti CAS communication)
# VLAN 20: Mesh Grid Backbone (Inter-node 9P2000.aead, multi-hop datagrams)
# VLAN 30: Terminal Display Fabric (Interactive Venus GPU and audio streams)

clear vm config

# -----------------------------------------------------------------------------
# 2. Template: Venti CAS Storage Nodes (venti01, venti02, venti03)
# -----------------------------------------------------------------------------
vm config memory 2048
vm config vcpus 2
vm config disk /var/lib/minimega/images/r9-venti-base.qc2
vm config net 10
vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-net-pci,netdev=net0 -drive file=/var/lib/minimega/images/venti-arena.raw,if=none,id=arenadisk,format=raw -device nvme,drive=arenadisk,serial=VENTIARENA"
vm config snapshot true

vm launch kvm venti01
vm launch kvm venti02
vm launch kvm venti03

# -----------------------------------------------------------------------------
# 3. Template: Fossil Mesh Storage Node (fossil01)
# -----------------------------------------------------------------------------
clear vm config
vm config memory 4096
vm config vcpus 4
vm config disk /var/lib/minimega/images/r9-fossil-base.qc2
# Dual-homed: NIC 0 on Storage VLAN 10, NIC 1 on Mesh Grid VLAN 20
vm config net 10 20
vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -drive file=/var/lib/minimega/images/fossil-cache.raw,if=none,id=fossilcache,format=raw -device virtio-blk-pci,drive=fossilcache"
vm config snapshot true

vm launch kvm fossil01

# -----------------------------------------------------------------------------
# 4. Template: Domain Authority Controller (da01)
# -----------------------------------------------------------------------------
clear vm config
vm config memory 2048
vm config vcpus 2
vm config disk /var/lib/minimega/images/r9-da-base.qc2
vm config net 20
vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-net-pci,netdev=net0"
vm config snapshot true

vm launch kvm da01

# -----------------------------------------------------------------------------
# 5. Template: Stateless Compute Instances (cpu01 to cpu06)
# -----------------------------------------------------------------------------
clear vm config
vm config memory 2048
vm config vcpus 2
vm config kernel /var/lib/minimega/images/r9-9load
vm config initrd /var/lib/minimega/images/r9-bootproto.cpio
vm config net 20
vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-net-pci,netdev=net0"
vm config snapshot false

vm launch kvm cpu01
vm launch kvm cpu02
vm launch kvm cpu03
vm launch kvm cpu04
vm launch kvm cpu05
vm launch kvm cpu06

# -----------------------------------------------------------------------------
# 6. Template: Interactive Graphical Terminals (term01, term02)
# -----------------------------------------------------------------------------
clear vm config
vm config memory 2048
vm config vcpus 2
vm config disk /var/lib/minimega/images/r9-term-base.qc2
# Dual-homed: NIC 0 on Mesh Grid VLAN 20, NIC 1 on Display Fabric VLAN 30
vm config net 20 30
vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-vga-gl -display egl-headless -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1"
vm config snapshot true

vm launch kvm term01
vm launch kvm term02

# -----------------------------------------------------------------------------
# 7. Start Cluster Fabric
# -----------------------------------------------------------------------------
vm start all
```

---

## 3. Cryptographic Identity Registry, ACL Masks & Delegated Authority Framework

In the Plan r9 mesh, identity and access rights are not stored in mutable files on disk. Instead, every participant possesses an Ed25519-signed **`MeshCert`** credential binding their static public encryption key to an authorized set of group capabilities.

### 3.1 Formal Persona Registry

The testbed defines eight discrete security personas to evaluate access control boundaries, collaborative sharing, and role-based privilege isolation:

| UID | Persona | Role Flag (`cert_flags`) | Default Group Bits | Primary Mesh Node | Test Suite Responsibility |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **0** | `glenda` | `AUTHORITY` (`0x04`) | `0xFFFF_FFFF_FFFF_FFFF` | `da01` | **Domain Root Authority:** Holds root master key `kid=1`; signs primary domain certificates and master CRLs. |
| **1001** | `larry` | `USER` (`0x02`) | `0x0000_0000_0000_0005` | `cpu01`, `term01` | **Collaborator A:** Member of `dev` (`0x0001`) and `pair_ab` (`0x0004`); shares private code with Curly. |
| **1002** | `curly` | `USER` (`0x02`) | `0x0000_0000_0000_0005` | `cpu02` | **Collaborator B:** Member of `dev` (`0x0001`) and `pair_ab` (`0x0004`); recipient of Larry's pairwise shares. |
| **1003** | `moe` | `USER` (`0x02`) | `0x0000_0000_0000_0003` | `cpu03`, `term02` | **Collaborator C / Team Lead:** Member of `dev` (`0x0001`) and `stooges` (`0x0002`); excluded from `pair_ab`. |
| **1004** | `bob` | `USER` (`0x02`) | `0x0000_0000_0000_0008` | `cpu04` | **Security Auditor:** Restricted member of `audit` (`0x0008`); read-only access to system telemetry logs. |
| **1005** | `eve` | `USER` (`0x02`) | `0x0000_0000_0000_0000` | `cpu05` | **Adversary Probe:** Zero group bits; attempts unauthorized traversals, replay attacks, and lease snooping. |
| **1006** | `dan` | `AUTHORITY` (`0x04`) | `0x0000_0000_0000_002F` | `da01`, `cpu01` | **Delegated Domain Officer:** Holds subordinate authority credentials; authorized to issue edge certificates. |
| **2001** | `alice` | `USER` (`0x02`) | `0x0000_0000_0000_0010` | `cpu06` | **Cross-Domain Peer:** Valid credentials within `archive.r9`; unmapped and attenuated within `lab.r9`. |

### 3.2 Domain Group Bitmask Allocation (`groups_mask_le`)

The 64-bit integer bitmask represents atomic domain access groups:

* Bit 0 (`0x0001`): `dev` — General engineering workspace and shared build artifacts.
* Bit 1 (`0x0002`): `stooges` — Broad collaborative workspace shared by Larry, Curly, and Moe.
* Bit 2 (`0x0004`): `pair_ab` — Restricted pairwise enclave shared exclusively between Larry and Curly.
* Bit 3 (`0x0008`): `audit` — System event logs, latency metrics, and security audit manifests.
* Bit 4 (`0x0010`): `archive` — Content-addressed archival storage arenas on Venti.
* Bit 5 (`0x0020`): `secops` — Restricted cryptographic operations and delegated authority administrative tools.

### 3.3 The `CertFlags::AUTHORITY` Privilege Architecture

In the r9 specification, `CertFlags` governs the architectural capabilities of a credential:
* `CertFlags::NONE` (`0x00`): Uncertified static pinned mode.
* `CertFlags::NODE` (`0x01`): Authorized to bind transport endpoints and terminate multi-hop mesh routes.
* `CertFlags::USER` (`0x02`): Authorized to issue 9P file transactions using personal `principal_uid` and `groups_mask`.
* `CertFlags::AUTHORITY` (`0x04`): **Cryptographic Delegation.** Entitles the holder to act as an intermediate certificate authority. A user possessing `CertFlags::AUTHORITY` is cryptographically permitted to sign subordinate `MeshCert` credentials, mint new group bitmasks within their delegated delegation range, and publish signed Roaring Bitmap CRLs (`SignedCrlHeader`).

Nodes verify delegated credentials through recursive certificate chain validation:
1. The leaf certificate's signature is verified against the delegated authority's Ed25519 public key.
2. The delegated authority's certificate is inspected to confirm that bit `0x04` is asserted in `cert_flags`.
3. The delegated authority's certificate is verified against the Domain Authority's master public key (`kid=1`).
4. Both certificates are evaluated against `/n/dom/<dom>/revoked.roar` to verify that neither serial ID is revoked.

---

### 3.4 Procedure: Creating and Provisioning an Authority User (`CertFlags::AUTHORITY`)

Provisioning a delegated authority user requires generating an asymmetric signing keypair, constructing the binary certificate with role bit `0x04`, signing the certificate with the master Domain Authority key, and loading the material into the user's local `factotum`.

#### Step 1: Generate Cryptographic Keypairs on the Controller Node
On node `da01`, the administrator executes `domctl` to generate an Ed25519 signing keypair for the delegated authority and a static X25519 keypair for secure transport:

```rc
# 1. Generate Ed25519 signing keypair for Dan (Delegated Authority)
domctl keygen -t ed25519 -o /adm/keys/dan_sign.priv -p /adm/keys/dan_sign.pub

# 2. Generate static X25519 transport keypair for Dan
domctl keygen -t x25519 -o /adm/keys/dan_x25519.priv -p /adm/keys/dan_x25519.pub
```

#### Step 2: Assemble and Sign the Delegated Authority Certificate
The master Domain Authority constructs the 152-byte `MeshCert`. The parameter `--flags 0x06` asserts both `CertFlags::USER` (`0x02`) and `CertFlags::AUTHORITY` (`0x04`):

```rc
# Mints MeshCert with CertFlags::AUTHORITY (0x04) asserted
domctl cert-issue \
    --ca-priv /adm/keys/master_ca.priv \
    --ca-kid 1 \
    --domain lab.r9 \
    --uid 1006 \
    --serial 501 \
    --flags 0x06 \
    --valid-epochs 1..100 \
    --groups 0x000000000000002F \
    --pub-x25519 /adm/keys/dan_x25519.pub \
    --sign-ed25519 /adm/keys/dan_sign.pub \
    --out /adm/certs/dan_authority.cert
```

#### Step 3: Binary Verification of the Generated `MeshCert`
The structural layout of `/adm/certs/dan_authority.cert` is validated against the fixed 152-byte specification:
* Offset `0` (`version`): `0x01` (`MESH_CERT_VERSION`).
* Offset `1` (`cert_flags`): `0x06` (`USER | AUTHORITY`).
* Offset `2..4` (`valid_from_epoch_le`): `0x0001`.
* Offset `4..6` (`expires_epoch_le`): `0x0064`.
* Offset `6..8` (`issuer_key_id_le`): `0x0001` (Master Root Key).
* Offset `8..12` (`serial_id_le`): `0x000001F5` (501).
* Offset `12..16` (`principal_uid_le`): `0x000003EE` (1006).
* Offset `16..24` (`groups_mask_le`): `0x2F` (`dev | stooges | pair_ab | audit | secops`).
* Offset `24..40` (`domain_hash`): `BLAKE3_128("r9 mesh authdomlab.r9")`.
* Offset `40..56` (`node_id`): Derived 16-byte address.
* Offset `56..88` (`static_x25519_pub`): 32-byte public key.
* Offset `88..152` (`signature`): 64-byte Ed25519 signature over bytes `0..88`.

#### Step 4: Inject Authority Credentials into User's Factotum
The keys and signed certificate are published to `/n/dom/lab.r9/peers/` and loaded into Dan's active `factotum` instance on `cpu01`:

```rc
# Convert binary certificate to hex representation
cert_hex=`{xxd -p -c 152 /adm/certs/dan_authority.cert}
priv_hex=`{xxd -p -c 32 /adm/keys/dan_x25519.priv}
sign_priv_hex=`{xxd -p -c 32 /adm/keys/dan_sign.priv}

# Inject credentials into Factotum control interface
echo 'key proto=noise_ik dom=lab.r9 user=dan !priv=' ^ $priv_hex ^ ' cert=' ^ $cert_hex > /mnt/factotum/ctl
echo 'key proto=mesh_ca dom=lab.r9 kid=501 !signpriv=' ^ $sign_priv_hex > /mnt/factotum/ctl
```

Once loaded, Dan is recognized as an active subordinate authority capable of issuing sub-credentials for temporary workers, modifying group allocations, and signing revocation updates.

---

## 4. Comprehensive End-to-End Mesh Test Matrix

The test matrix comprises six automated verification suites covering every operational boundary of the mesh:

1. **Suite 1: Mesh VFS Discretionary Sharing:** Pairwise enclaves, group bitmasks, and per-transaction `EXT_CAP_TOKEN` enforcement.
2. **Suite 2: 9P2000.aead Leases & Cache Coherence:** Distributed `QTLEASED` contracts, asynchronous `Tlease_revoke` callbacks, and single-tenant lease fencing.
3. **Suite 3: Multi-Domain Federation & Cryptographic Boundaries:** Cross-domain ticket negotiation via `factotum` and domain hash isolation (`lab.r9` vs. `archive.r9`).
4. **Suite 4: Hardware MMU Isolation, `RFNOLEGACY` & `BulkPage` Demand Paging:** Process address-space isolation (`CR3`/`TTBR0`), `rfork(RFNOLEGACY)` (`bit 18`) enforcement on `CHAN_UNTRUSTED_WIRE` channels, SIMD register scrubbing, and lazy `MeshLane::BulkPage` demand decryption.
5. **Suite 5: Mesh Messaging & Multi-Lane Stream Visibility:** Private `chat-rs` threads and multi-lane 9P transport streams (`MeshLane::Control`, `Metadata`, and `BulkPage`).
6. **Suite 6: Delegated Authority Lifecycle & Emergency Revocation:** Subordinate certificate issuance, non-authority signature rejection, and emergency invalidation via Roaring Bitmap CRLs.

---

### Test Suite 1: Discretionary File Sharing & Mesh Group ACL Enforcement

#### Test 1.1: Cryptographic Pairwise Enclave Sharing (Larry & Curly vs. Moe & Eve)
* **Goal:** Verify that Larry (`UID 1001`) can share a restricted directory with Curly (`UID 1002`) using group mask `pair_ab` (`0x0004`), while Moe (`UID 1003`) and Eve (`UID 1005`) are completely barred from traversing or reading the path.
* **Pre-Conditions:** `fossil01` is running. Larry and Curly hold valid `MeshCert`s with bit `0x0004` asserted. Moe holds bit `0x0002` (`stooges`). Eve holds `0x0000`.
* **Execution Sequence:**
  1. On `cpu01`, Larry creates the directory and file:
     ```rc
     mkdir -p /usr/larry/shared_ab
     echo "Confidential_AB_Payload_9481" > /usr/larry/shared_ab/spec.txt
     chgrp pair_ab /usr/larry/shared_ab
     chgrp pair_ab /usr/larry/shared_ab/spec.txt
     chmod 750 /usr/larry/shared_ab
     chmod 640 /usr/larry/shared_ab/spec.txt
     ```
  2. On `cpu02`, Curly reads `/usr/larry/shared_ab/spec.txt`.
  3. On `cpu03`, Moe attempts `ls /usr/larry/shared_ab` and `cat /usr/larry/shared_ab/spec.txt`.
  4. On `cpu05`, Eve attempts `cat /usr/larry/shared_ab/spec.txt`.
* **Assertions:**
  * Curly's 9P2000.aead request presents `EXT_CAP_TOKEN` carrying `groups_mask` with bit `0x0004` set. Read succeeds, returning exact string `Confidential_AB_Payload_9481`.
  * Curly's attempt to append data (`echo "bad" >> spec.txt`) fails with `permission denied` (file mode is `0640`).
  * Moe's `Twalk` carries a grant where `(groups_mask & 0x0004) == 0`. The server rejects the traversal with `Rerror("permission denied")` (`Eperm`). Zero directory metadata crosses the wire.
  * Eve's read request fails with `Eperm`.

#### Test 1.2: Dynamic Group Provisioning (Larry + Moe vs. Curly)
* **Goal:** Validate that a newly defined group bit (`0x0004` for `pair_lm`), provisioned dynamically by the Domain Authority without restarting the file server or altering `/adm/users`, successfully grants access to Larry and Moe while barring Curly.
* **Execution Sequence:**
  1. On `da01`, the Domain Authority signs updated `MeshCert`s for Larry (serial `201`) and Moe (serial `203`) asserting group bit `0x0004`.
  2. The DA adds old serials `101` and `103` to `/n/dom/lab.r9/revoked.roar` and increments `crl_seq`.
  3. Larry and Moe ingest their updated certificates into `factotum` via `/mnt/factotum/ctl`.
  4. Larry creates `/usr/larry/shared_lm/data.txt` with mode `0640` and group bit `0x0004`.
  5. Moe reads the file from `cpu03`.
  6. Curly attempts to read the file from `cpu02`.
* **Assertions:**
  * `fossil01` reloads `revoked.roar` in constant time $\mathcal{O}(1)$ and validates the new certificates during 9P2000.aead channel negotiation.
  * Moe successfully reads the file using his newly minted `EXT_CAP_TOKEN`.
  * Curly's request is rejected with `Eperm` because his active certificate lacks bit `0x0004`.

---

### Test Suite 2: Distributed 9P2000.aead Leases, Cache Coherence & Transport Isolation

#### Test 2.1: Concurrent Read Leases on Multi-Core Compute Nodes
* **Goal:** Verify that concurrent read access from `cpu01`, `cpu02`, and `cpu03` grants `QTLEASED` read leases, recorded in an inline `ClientSet` without heap allocation.
* **Execution Sequence:**
  1. `cpu01`, `cpu02`, and `cpu03` execute concurrent reads on `/usr/moe/collab/plan.txt`.
  2. Inspect the server's in-memory `LeaseRecord` via debug telemetry.
* **Assertions:**
  * `fossil01` records the node IDs in `ClientSet::Inline { count: 3, ids: [1001, 1002, 1003] }`.
  * Subsequent reads on `cpu01` through `cpu03` hit local DRAM page caches with zero network wire packets.

#### Test 2.2: Conflicting Write Invalidation via `Tlease_revoke`
* **Goal:** Verify cache consistency when an exclusive write conflicts with outstanding read leases.
* **Execution Sequence:**
  1. On `cpu02`, Curly opens `/usr/moe/collab/plan.txt` for writing (`OWRITE`).
  2. `fossil01` upgrades Curly's lease to `ExclusiveWrite` and emits `Tlease_revoke` on `MeshLane::Control` to `cpu01` and `cpu03`, carrying affected 4 KB block ranges.
  3. `cpu01` receives `Tlease_revoke`, invalidates matching blocks in its local page cache, and returns `Rlease_ack`.
  4. On `cpu01`, Larry reads `/usr/moe/collab/plan.txt`.
* **Assertions:**
  * Larry's read misses the local cache and issues an authenticated `Tread` over `MeshLane::BulkPage`, fetching the modified contents.

#### Test 2.3: Unresponsive Tenant Fencing on Pooled Channels
* **Goal:** Verify that if an adversary or wedged process on `cpu05` fails to acknowledge `Tlease_revoke`, the server fences only that client's lease state without dropping the shared node transport channel.
* **Execution Sequence:**
  1. Eve on `cpu05` holds an active read lease and deliberately drops incoming `Tlease_revoke` messages.
  2. `fossil01` detects `LEASE_ACK_TIMEOUT` (5 seconds).
* **Assertions:**
  * `fossil01` increments `min_valid_lease_gen` for Eve's `client_id` (`1005`), invalidating all her cached leases.
  * Legitimate compute processes sharing the pooled connection to `cpu05` continue transacting without transport resets.

---

### Test Suite 3: Multi-Domain Federation & Cryptographic Attenuation

#### Test 3.1: Cryptographic Domain Boundary Isolation (`lab.r9` vs. `archive.r9`)
* **Goal:** Verify that valid credentials issued by an external domain authority (`archive.r9`) cannot be transplanted to authenticate within `lab.r9`.
* **Execution Sequence:**
  1. Alice on `cpu06` possesses a valid `MeshCert` signed by the `archive.r9` authority.
  2. Alice dials `fossil01` in domain `lab.r9`, presenting her `archive.r9` certificate in `Noise_IKpsk2` Message 1.
* **Assertions:**
  * `fossil01` computes `expected_domain = BLAKE3_128("r9 mesh authdomlab.r9")`.
  * Certificate verification fails with `CertError::DomainMismatch`. The handshake aborts immediately; no session keys are derived.

#### Test 3.2: Cross-Domain Multi-Mount via Factotum
* **Goal:** Verify that a user holding independent keys for two distinct mesh domains can maintain simultaneous, cryptographically isolated mounts.
* **Execution Sequence:**
  1. On `cpu01`, Larry loads `factotum` with distinct credentials for `lab.r9` and `archive.r9`.
  2. Mounts `lab.r9` storage to `/n/lab` and `archive.r9` CAS arenas to `/n/archive`.
* **Assertions:**
  * Both mounts establish separate 9P2000.aead channels with distinct session secrets ($S_{\text{session,A}}$ and $S_{\text{session,B}}$).
  * Larry accesses both namespaces concurrently with zero key crosstalk.

---

### Test Suite 4: Hardware MMU Isolation, `RFNOLEGACY` & `BulkPage` Demand Paging

#### Test 4.1: Hardware MMU Process Isolation & `rfork(RFNOLEGACY)` Enforcement
* **Goal:** Verify that independent processes stay isolated by hardware MMU page tables (`CR3` / `TTBR0`) and that processes opting out of cleartext legacy peers via `rfork(RFNOLEGACY)` (`1 << 18`) cannot bind, mount, walk, or inherit `CHAN_UNTRUSTED_WIRE` channels (replacing the retired software RAM encryption / `rfork(RFCKEY)` test per v3.0 compendium §1 and CORR-04).
* **Execution Sequence:**
  1. A parent process forks two independent address spaces (`rfork(RFPROC)`); Child 1 writes a secret buffer into its private heap and passes its virtual address to Child 2.
  2. Child 2 attempts to read that address, and also spawns a restricted child with `rfork(RFPROC | RFNOLEGACY)` (bit 18).
  3. The `RFNOLEGACY` child attempts to bind, mount, open, and walk a channel bridged through `port/src/legacy_9p.rs` (`CHAN_UNTRUSTED_WIRE`).
* **Assertions:**
  * Hardware MMU translation isolates Child 1's private mapping from Child 2 (`#PF` / translation fault on cross-process access, with zero software RAM encryption overhead).
  * The `RFNOLEGACY` flag is inherited across `rfork` and preserved across `exec`, and every `bind`, `mount`, `open`, or `walk` targeting a `CHAN_UNTRUSTED_WIRE` channel fails with `Eperm`.
  * Legacy gateway bounce frames are zeroized and cache-cleaned (`CLFLUSHOPT` on x86_64, `DC CIVAC + DSB ISH` on aarch64) immediately after translation.

#### Test 4.2: Zero-Copy Demand Paging & SIMD Register Scrubbing
* **Goal:** Verify that bulk data received on `MeshLane::BulkPage` is placed into un-zeroed physical frames without decryption, decrypting only on page fault with non-temporal streaming and register scrubbing.
* **Execution Sequence:**
  1. A compute process reads an executable binary over `9P2000.aead`.
  2. Network frames DMA directly into `UninitializedFrame` descriptors.
  3. The thread executes code on the page, triggering a page fault (`#PF`).
* **Assertions:**
  * Ingress handler verifies the 32-byte Payload MAC without decrypting data.
  * Architecture `#PF` handler decrypts the page at ChaCha20 counter $1 + 64 \times \text{page\_idx}$.
  * The faulting 64-byte line is written cache-hot, the remaining 4,032 bytes are written non-temporally, and SIMD registers (`ymm0..ymm5` on x86_64, `v0..v5` on aarch64) are scrubbed before returning to user space.

---

### Test Suite 5: Mesh Messaging & Multi-Lane Stream Visibility

#### Test 5.1: Private End-to-End Chat Thread Isolation (`chat-rs`)
* **Goal:** Verify that direct messaging between Larry on `term01` and Curly on `cpu02` is completely hidden from Moe and Eve.
* **Execution Sequence:**
  1. On `term01`, Larry sends a direct message to Curly via `upas/send curly`.
  2. Moe inspects the `/mail/box` channel.
  3. Eve executes packet snooping on the network mesh interface.
* **Assertions:**
  * Curly receives and decrypts the message in `chat-rs`.
  * Moe cannot read the mailbox file (`Eperm`).
  * Wire packets captured by Eve are encrypted under `Noise_IKpsk2` session keys; BLAKE3 MAC verification prevents traffic tampering.

---

### Test Suite 6: Delegated Authority Lifecycle, Sub-Issuance & Emergency Revocation

#### Test 6.1: Sub-Certificate Issuance by a Delegated Authority (`CertFlags::AUTHORITY`)
* **Goal:** Verify that a delegated authority user (`dan`, `UID 1006`) possessing `CertFlags::AUTHORITY` can independently issue valid sub-certificates for ephemeral worker nodes without utilizing the master CA private key.
* **Pre-Conditions:** Dan holds a valid `MeshCert` (serial `501`) with `cert_flags = 0x06` signed by master CA `kid=1`.
* **Execution Sequence:**
  1. On `da01`, Dan generates an ephemeral keypair for temporary worker node `worker99` (`UID 1099`).
  2. Dan uses `domctl` to sign a subordinate `MeshCert` (serial `701`) with `groups_mask = 0x0001` (`dev`), signing with his delegated key `kid=501`.
  3. `worker99` connects to `fossil01` over `9P2000.aead`, presenting the sub-certificate.
* **Assertions:**
  * `fossil01` traces the issuer chain: verifies `worker99` cert under Dan's public key `kid=501`, confirms that Dan's cert has `CertFlags::AUTHORITY`, and validates Dan's cert under root CA `kid=1`.
  * The handshake succeeds. `fossil01` mints a `CapGrant` binding `principal_uid = 1099` and `groups_mask = 0x0001`.
  * `worker99` successfully reads `/usr/glenda/dev/build.rc`.

#### Test 6.2: Privilege Escalation Prevention (Non-Authority User Signature Rejection)
* **Goal:** Verify that a standard user possessing only `CertFlags::USER` (`moe`, `UID 1003`) cannot forge or sign certificates.
* **Execution Sequence:**
  1. Moe generates an Ed25519 signing key and signs a counterfeit `MeshCert` for Eve granting group mask `0xFFFF`.
  2. Eve presents the counterfeit certificate to `fossil01`.
* **Assertions:**
  * `fossil01` inspects Moe's certificate in the signing chain.
  * Because `(moe.cert_flags & CertFlags::AUTHORITY) == 0`, verification aborts with `CertError::MissingRequiredRole(CertFlags::AUTHORITY)`.
  * Connection is dropped with `Eperm`.

#### Test 6.3: Emergency Revocation of Delegated Authority via Roaring Bitmap CRL
* **Goal:** Verify that when the master Domain Authority revokes Dan's delegated authority certificate, Dan, all sub-certificates issued by Dan, and all active `EXT_CAP_TOKEN` sessions are terminated instantly across the mesh.
* **Execution Sequence:**
  1. While `worker99` and Dan hold active, open 9P sessions on `fossil01`, root administrator Glenda issues an emergency revocation.
  2. On `da01`, Glenda adds Dan's serial ID (`501`) to `/n/dom/lab.r9/revoked.roar`, increments `crl_seq`, signs the 144-byte `SignedCrlHeader`, and publishes the file.
  3. `fossil01` receives a cache lease invalidation callback and hot-reloads `revoked.roar`.
  4. Dan attempts a read on `/usr/glenda/secops/audit.log`.
  5. `worker99` attempts a read on `/usr/glenda/dev/build.rc`.
* **Assertions:**
  * On Dan's transaction, `verify_active_cap_entry` checks `crl.is_serial_revoked(501)` in constant time $\mathcal{O}(1)$. The check returns `true`; the server halts the RPC and returns `Eperm`.
  * On `worker99`'s transaction, the server detects that the signing parent certificate (`serial 501`) is revoked in `revoked.roar`. Access is denied immediately.
  * Both active sessions are terminated without tearing down underlying TCP transport connections or rebooting storage nodes.

---

## 5. In-Guest Automated Test Script (`tests/mesh_perm_test.rc`)

The following executable Plan 9 `rc` script executes inside guest compute instances to run the automated assertions:

```rc
#!/bin/rc
# /sys/src/tests/mesh_perm_test.rc - Automated r9 Mesh Security Verification

fn assert_ok {
    desc=$1
    shift
    if(! $*){
        echo 'FAIL:' $desc
        exit 1
    }
    echo 'PASS:' $desc
}

fn assert_fail {
    desc=$1
    shift
    if($* >/dev/null >[2]/dev/null){
        echo 'FAIL (unexpected success):' $desc
        exit 1
    }
    echo 'PASS (correctly denied):' $desc
}

echo '=== Starting r9 Mesh Permissions & Security Verification Suite ==='

# -----------------------------------------------------------------------------
# 1. Cryptographic Pairwise Enclave Sharing (Suite 1)
# -----------------------------------------------------------------------------
echo '--- Suite 1: Discretionary Pairwise Sharing ---'
assert_ok 'Larry creates pairwise directory' \
    mkdir -p /usr/larry/shared_ab

assert_ok 'Larry writes confidential payload' \
    echo 'Confidential_AB_Payload_9481' > /usr/larry/shared_ab/spec.txt

assert_ok 'Larry sets pair_ab group' \
    chgrp pair_ab /usr/larry/shared_ab && chgrp pair_ab /usr/larry/shared_ab/spec.txt

assert_ok 'Larry sets restrictive mode bits' \
    chmod 750 /usr/larry/shared_ab && chmod 640 /usr/larry/shared_ab/spec.txt

assert_ok 'Curly reads pair_ab payload' \
    rfork u; user=curly; cat /usr/larry/shared_ab/spec.txt

assert_fail 'Curly cannot append to 640 file' \
    rfork u; user=curly; echo 'illegal' >> /usr/larry/shared_ab/spec.txt

assert_fail 'Moe cannot list pair_ab directory' \
    rfork u; user=moe; ls /usr/larry/shared_ab

assert_fail 'Moe cannot read pair_ab file' \
    rfork u; user=moe; cat /usr/larry/shared_ab/spec.txt

assert_fail 'Eve is denied access to pair_ab' \
    rfork u; user=eve; cat /usr/larry/shared_ab/spec.txt

# -----------------------------------------------------------------------------
# 2. Team Collaboration & Distributed Leases (Suite 2)
# -----------------------------------------------------------------------------
echo '--- Suite 2: Team Collaboration & Leases ---'
assert_ok 'Moe creates team workspace' \
    mkdir -p /usr/moe/collab && echo 'Plan_Alpha' > /usr/moe/collab/plan.txt

assert_ok 'Moe assigns stooges group' \
    chgrp stooges /usr/moe/collab && chgrp stooges /usr/moe/collab/plan.txt

assert_ok 'Moe sets team permissions' \
    chmod 770 /usr/moe/collab && chmod 660 /usr/moe/collab/plan.txt

assert_ok 'Larry contributes to plan' \
    rfork u; user=larry; echo 'Larry_Approved' >> /usr/moe/collab/plan.txt

assert_ok 'Curly contributes to plan' \
    rfork u; user=curly; echo 'Curly_Approved' >> /usr/moe/collab/plan.txt

assert_fail 'Bob cannot read team workspace' \
    rfork u; user=bob; cat /usr/moe/collab/plan.txt

# -----------------------------------------------------------------------------
# 3. Delegated Authority & Sub-Issuance (Suite 6)
# -----------------------------------------------------------------------------
echo '--- Suite 6: Delegated Authority Lifecycle ---'
assert_ok 'Dan loads Authority MeshCert into Factotum' \
    rfork u; user=dan; echo 'key proto=noise_ik dom=lab.r9 user=dan cert='$DAN_CERT_HEX > /mnt/factotum/ctl

assert_ok 'Dan accesses secops administrative log' \
    rfork u; user=dan; cat /usr/glenda/secops/audit.log

assert_fail 'Moe cannot access secops administrative log' \
    rfork u; user=moe; cat /usr/glenda/secops/audit.log

assert_ok 'Worker99 uses Dan-signed sub-certificate' \
    rfork u; user=worker99; cat /usr/glenda/dev/build.rc

# -----------------------------------------------------------------------------
# 4. Emergency CRL Revocation Assertion
# -----------------------------------------------------------------------------
echo '--- Suite 6.3: Emergency Roaring CRL Invalidation ---'
# Simulate DA publishing updated revoked.roar containing serial 501
assert_ok 'DA publishes CRL revoking Dan' \
    domctl crl-revoke --domain lab.r9 --serial 501 --out /n/dom/lab.r9/revoked.roar

# Verify instant revocation
assert_fail 'Dan access blocked immediately via Roaring CRL' \
    rfork u; user=dan; cat /usr/glenda/secops/audit.log

assert_fail 'Worker99 sub-certificate revoked transitively' \
    rfork u; user=worker99; cat /usr/glenda/dev/build.rc

echo '=== All Mesh Verification Suites Completed Successfully ==='
```

---

## 6. Host-Side Mesh Test Orchestration Driver (`run_cluster_tests.sh`)

To execute the entire verification suite automatically from the hypervisor host without manual intervention, the driver script coordinates minimega, deploys network overlays, injects test scripts, and monitors assertion exit codes:

```bash
#!/usr/bin/env bash
# /opt/r9/scripts/run_cluster_tests.sh - Automated Mesh Test Orchestrator
set -euo pipefail

echo "[*] Step 1: Deploying 12-Node r9 Mesh Fabric via minimega..."
minimega -e "read /opt/r9/minimega/cluster_topology.mm"

echo "[*] Step 2: Waiting for mesh instances to complete kernel boot..."
sleep 20

echo "[*] Step 3: Verifying storage mesh transport connectivity..."
minimega -e "vm cc fossil01 exec venti/ping venti01"
minimega -e "vm cc fossil01 exec venti/ping venti02"
minimega -e "vm cc fossil01 exec venti/ping venti03"

echo "[*] Step 4: Bootstrapping Domain Authority and Root Keys on da01..."
minimega -e "vm cc da01 exec domctl ca-init --domain lab.r9 --kid 1"
minimega -e "vm cc da01 exec domctl provision-cluster-certs"

echo "[*] Step 5: Distributing /n/dom Synthetic Directory Mounts..."
minimega -e "vm cc fossil01 exec mount -c /net/mesh!da01!564 /n/dom"
minimega -e "vm cc cpu01 exec mount -c /net/mesh!da01!564 /n/dom"
minimega -e "vm cc cpu02 exec mount -c /net/mesh!da01!564 /n/dom"
minimega -e "vm cc cpu03 exec mount -c /net/mesh!da01!564 /n/dom"

echo "[*] Step 6: Injecting and executing in-guest verification harness on cpu01..."
minimega -e "vm cc cpu01 copy /opt/r9/tests/mesh_perm_test.rc /sys/src/tests/mesh_perm_test.rc"
minimega -e "vm cc cpu01 exec rc -c /sys/src/tests/mesh_perm_test.rc"

echo "[*] Step 7: Executing Cross-Domain Federation Tests on cpu06 (archive.r9)..."
minimega -e "vm cc cpu06 exec rc -c /sys/src/tests/federation_test.rc"

echo "[*] SUCCESS: All Plan r9 Mesh security and permissions test suites passed!"
```

---

## 7. Verification Gate Checklist

In accordance with Phase 5 verification standards, the automated CI test pipeline verifies each architectural invariant against the test matrix:

| Test Identifier | Target Boundary | Success Invariant |
| :--- | :--- | :--- |
| `TEST_MESH_PAIR_SHARE` | Discretionary Access | Curly reads payload; Moe and Eve receive `Eperm` at `Twalk`; zero metadata leaked. |
| `TEST_DYNAMIC_GROUP` | Capability Minting | Adding group bit `0x0004` to `MeshCert` grants access dynamically without server restart. |
| `TEST_LEASE_REVOKE` | Cache Coherence | Conflicting write triggers `Tlease_revoke`; cache invalidated; fresh data read over `BulkPage`. |
| `TEST_POOLED_FENCE` | Channel Multiplexing | Unresponsive tenant on `cpu05` fenced in constant time $\mathcal{O}(1)$; shared node transport survives. |
| `TEST_DOMAIN_ATTEN` | Federation Boundary | `archive.r9` certificate rejected with `CertError::DomainMismatch` when presented to `lab.r9`. |
| `TEST_MMU_RFNOLEGACY` | Isolation & Legacy Guard | Hardware MMU isolates process address spaces; `rfork(RFNOLEGACY)` (bit 18) blocks `CHAN_UNTRUSTED_WIRE` bind/mount/walk/open with `Eperm`. |
| `TEST_BULKPAGE_PAGER` | `BulkPage` Demand Paging | Wire-ciphertext `BulkPage` DMA frames decrypt once on `#PF` at counter `1 + 64i` with non-temporal writes and SIMD register scrub. |
| `TEST_AUTH_SUB_ISSUE` | Delegated Authority | User with `CertFlags::AUTHORITY` issues valid sub-certificate; leaf node mounts successfully. |
| `TEST_AUTH_NON_ESC` | Role Separation | Standard user (`0x02`) attempting to sign certificate fails `MissingRequiredRole(0x04)`. |
| `TEST_ROARING_REVOKE` | Emergency Revocation | Revoking authority serial in `revoked.roar` terminates active `EXT_CAP_TOKEN` sessions in constant time $\mathcal{O}(1)$. |
