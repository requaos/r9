# Plan r9 `roads` Federated Identity & Capability Arbitration Specification

```text
Network Working Group                                     Plan r9 Architecture Group
Specification: R9-ROADS-01                                              J. Doe, Ed.
Document Path: docs/r9-roads-federated-identity-spec.md
Category: Mesh Security & Federation                                Plan r9 Systems
Integrates: RFC 9200 (9P2000.aead), Noise_IKpsk2, factotum            December 2026
```

> **Codebase Alignment Note (2026-12-11):** Rust `factotum` lives at `sys/src/libstd_r9/examples/factotum/`, `domctl` at `sys/src/libstd_r9/examples/domctl/`, and `crypto/src/{cert,noise_ik,lane}.rs` is already landed (`06-03`–`06-05`). Companion specifications: `docs/r9-rbac-stacked-acl-spec.md` (`R9-RBAC-01`), `docs/r9-domctl-rbac-design.md` (`R9-DOMCTL-RBAC-01`), `docs/r9-roadssrv-daemon-design.md` (`R9-ROADSSRV-01`), and `docs/enrollsrv-claim-responder-design.md`. Because `roads` issues flat leaf certificates (`BUNDLE_FLAG_HAS_SUBCA == 0`), `EnrollBundle` remains 500 bytes (whereas delegated sub-CA bundles append 32B `subca_ed25519_pub` = 532B per `docs/cert-verify-chain-design.md` §3).

## Abstract

This specification defines **`roads`**, a polycentric, centrally arbitrated identity validation and capability-amplification fabric for the **Plan r9** distributed operating system. In traditional WebPKI, Certificate Authorities authenticate servers while clients connect anonymously until an application-layer login wall intervenes, forcing users to re-verify their identity independently across every organization and forcing partnering enterprises into brittle $\mathcal{O}(N^2)$ federation meshes.

`roads` establishes bilateral, cryptographically verified trust at the `9P2000.aead` transport and capability layers without eliminating anonymous connectivity. Each `roads` instance acts simultaneously as:
1. **A Centrally Arbitrated Root of Trust:** Enrolling users and domain public gateways after sufficient identity proofing (including multi-party / threshold co-signing for bilateral B2B and consortium deployments) and issuing flat 152-byte Ed25519-signed `MeshCert` credentials without delegating `CertFlags::AUTHORITY` (`0x04`).
2. **A Graduated Capability Amplifier:** Allowing public `exportfs` gateways to serve anonymous (`Tier 0`), `roads`-verified (`Tier 1`), and native domain (`Tier 2`) sessions through a single 1-RTT `Noise_IKpsk2` state machine—reserving stateful kernel resources (`StatefulHandle` slab slots, `QTLEASED` cache contracts, mutable `Fossil` trees, and `#G` compute queues) for accountable, revocable principals.
3. **An Organic Categorical & Inter-Domain TLD Fabric:** Functioning as semantic top-level domains (e.g., `commons.roads`, `clinical.roads`, `litho-jv.roads`) that project cross-organization service directories (`/n/dom/<roads>/services/`) and 64-bit orthogonal claim vocabularies while leaving local Role-Based Access Control (RBAC) and privilege ceilings sovereign to each participating domain administrator.

---

## 1. Architectural Motivation & Design Invariants

Plan r9 enforces strict cryptographic domain isolation by default: every 152-byte `MeshCert` binds to a 16-byte `domain_hash`:

$$\mathtt{domain\_hash} = \text{BLAKE3\_128}(\text{"r9 mesh authdom"} \parallel \mathtt{domain\_string})$$

Without a federation primitive, cross-domain `Noise_IKpsk2` handshakes fail with `CertError::DomainMismatch`, requiring external users or partner companies to enroll directly into a target domain's internal `da01` / `enroll01` hierarchy. Merging two companies into one domain or cross-signing internal root keys is unacceptable because external authorities could mint internal group bitmasks (such as `secops = 0x0020`) or collide with internal `principal_uid` numbers.

`roads` bridges independent r9 nodes and domains under six non-negotiable invariants:

1. **Zero Wire-Envelope Mutation:** `roads` introduces zero changes to the 28-byte `AeadHeader`, the 296-byte `Noise_IKpsk2` `Msg1`, the 112-byte `Msg2`, the 152-byte `MeshCert`, or the 144-byte `SignedCrlHeader`. All federation semantics operate within `factotum`, `exportfs`, and `/n/dom/` namespace projection.
2. **Central Arbitration & Flat Leaf Issuance:** A `roads` authority signs all enrolled user and gateway certificates directly (`(cert.cert_flags & CertFlags::AUTHORITY) == 0`). Participating domains **MUST** reject any federated `roads` credential asserting `CertFlags::AUTHORITY` (`0x04`), preventing rogue sub-CA delegation across organizational boundaries.
3. **Explicit Multi-Party Co-Signing:** Where two or more companies share an exclusive `roads` arbitrator, enrollment and CRL updates support explicit operator quorum approval and $k$-of-$n$ threshold Ed25519 signing (FROST), emitting standard 64-byte Ed25519 signatures verifiable by unmodified `#![no_std]`, `#![forbid(unsafe_code)]` verifiers in `crypto/src/cert.rs`.
4. **Anonymous Baseline Preserved:** Public r9 endpoints continue accepting anonymous `Noise_IKpsk2` sessions (`AUTH_FLAG_HAS_CERT = 0`), encrypting traffic with forward secrecy while scoping anonymous capabilities strictly to zero-RAM `StatelessCap` (`Immutable` `0x20`) trees and bounded flow credits.
5. **Sovereign Domain-Side RBAC & Hard Privilege Ceilings:** A `roads` certificate asserts *who* a principal is and *which `roads`-scoped claims* they hold; the receiving domain's local administrator decides *which local roles and group bits* those claims map to, bounded by a per-provider `allowed_local_mask` ceiling and partitioned federated UIDs (`0x8000_0000 | slot`).
6. **Three-Tier $\mathcal{O}(1)$ Roaring Revocation:** Trust can be severed instantaneously in $\mathcal{O}(1)$ time at three independent levels: (a) `roads` revoking a user globally, (b) a domain revoking a single external user locally, or (c) a domain defederating an entire `roads` provider.

---

## 2. Topology & Categorical TLD Model

Rather than forcing every machine and user into a single hierarchical DNS tree, `roads` instances operate as orthogonal trust and discovery fabrics mounted concurrently under `/n/dom/<roads_name>/`:

```text
                    ┌───────────────────────────────────────────┐
                    │       Centrally Arbitrated `roads`        │
                    │    (e.g., `litho-jv.roads` / Co-Signed)   │
                    │                                           │
                    │  /n/dom/litho-jv.roads/                   │
                    │   ├── ca.pub          (Ed25519 Root Key)  │
                    │   ├── revoked.roar    (QTLEASED CRL)      │
                    │   ├── domains/        (Gateway NODE certs)│
                    │   └── services/       (Exported resources)│
                    └─────────┬───────────────────────┬─────────┘
                              │                       │
             1. Gateway Reg   │                       │   1. Gateway Reg &
             & User Enrollment│                       │   QTLEASED CRL Watch
                              ▼                       ▼
               ┌─────────────────────┐         ┌─────────────────────┐
               │   Domain: acme.r9   │         │ Domain: foundry.r9  │
               │   (Sovereign da01)  │         │  (Sovereign da01)   │
               │                     │         │                     │
               │  edge01.acme.r9     │◄───────►│  edge01.foundry.r9  │
               │  RBAC Policy Engine │ 1-RTT   │  RBAC Policy Engine │
               └─────────────────────┘ 9P.aead └─────────────────────┘
```

### 2.1 Deployment Archetypes

1. **Public Civic / Commercial Root Providers (e.g., `civic.roads`, `global-id.roads`):** High-scale public identity authorities that perform out-of-band identity proofing (government ID, hardware attestation, organization verification, or payment-backed Sybil resistance) and issue verified `MeshCert` credentials to independent r9 users.
2. **Thematic & Industry Vertical TLDs (e.g., `clinical.roads`, `ml-commons.roads`, `grid-ops.roads`):** Category-specific providers whose 64-bit `groups_mask_le` encodes vertical-specific qualifications (e.g., `irb_approved`, `dataset_contributor`, `licensed_operator`) and whose `/n/dom/<roads>/services/` directory indexes orthogonally related resources contributed by dozens of independent institutions.
3. **Exclusive Bilateral / Consortium Arbitrators (e.g., `litho-jv.roads`):** Private `roads` nodes co-operated by two or more enterprises to arbitrate joint-venture access without merging internal `da01` roots, sharing `!psk` cluster secrets, or exposing internal employee directories.

---

## 3. Cryptographic Identity, Key Derivation & Certificate Profiles

### 3.1 `roads` Authority Keys & `domain_hash`

Every `roads` instance defines a canonical `roads_domain` string (e.g., `"litho-jv.roads"`) hashed via:

$$\mathtt{roads\_hash} = \text{BLAKE3\_128}(\text{"r9 mesh authdom"} \parallel \mathtt{roads\_domain})$$

The `roads` authority maintains an Ed25519 root signing key (`issuer_key_id = 1`, with monotonic rotation `2, 3, ...`). In co-signed consortium deployments, the public verification key `ca_pub[32]` is the aggregated threshold Ed25519 group public key; signing operations require a $k$-of-$n$ FROST signing round across designated partner operator vaults (`R9NVOPR1`), producing a standard 64-byte Ed25519 signature over bytes `0..88` of `MeshCert`.

### 3.2 User Identity Certificates (`CertFlags::NODE | CertFlags::USER`)

When a user enrolls with a `roads` provider, their local `factotum` generates a dedicated static X25519 keypair scoped to `dom=<roads_domain>` (or a pairwise per-destination keypair when privacy-preserving mode is requested) inside `noswap` + `private` + `RFNOLEGACY` memory.

The `roads` authority signs a 152-byte `MeshCert` with the following normative field profile:

| Offset | Field | Size | `roads` User Certificate Profile |
| :--- | :--- | :--- | :--- |
| `0` | `version` | `1B` | `0x01` (`MESH_CERT_VERSION`) |
| `1` | `cert_flags` | `1B` | `0x03` (`CertFlags::NODE \| CertFlags::USER`); bit `0x04` (`AUTHORITY`) **MUST** be `0` |
| `2..4` | `valid_from_epoch_le` | `2B` | `roads` issuance epoch (`u16` LE) |
| `4..6` | `expires_epoch_le` | `2B` | Bounding validity epoch (`u16` LE) |
| `6..8` | `issuer_key_id_le` | `2B` | Active `roads` signing key ID (`u16` LE) |
| `8..12` | `serial_id_le` | `4B` | Unique certificate serial within `<roads_domain>` (`u32` LE, non-zero) |
| `12..16` | `principal_uid_le` | `4B` | Provider-scoped 32-bit principal identifier (`roads_uid`, non-zero) |
| `16..24` | `groups_mask_le` | `8B` | **64-bit `roads` Claim Bitmask** (interpreted by domains as external claims, never raw local ACL bits) |
| `24..40` | `domain_hash` | `16B` | `BLAKE3_128("r9 mesh authdom" \|\| roads_domain)` |
| `40..56` | `node_id` | `16B` | `BLAKE3_128("r9 mesh node id" \|\| user_x25519_pub)` |
| `56..88` | `static_x25519_pub` | `32B` | User's static X25519 public key for `dom=<roads_domain>` |
| `88..152` | `signature` | `64B` | Ed25519 (or FROST threshold Ed25519) signature over `bytes[0..88]` |

### 3.3 Domain Public Access Gateway Certificates (`CertFlags::NODE`)

To solve the `Noise_IKpsk2` WAN first-contact problem—where an initiator must mix the responder's static X25519 public key (`<- s`) prior to transmitting `Msg1`—participating domains register their public `exportfs` gateways (e.g., `edge01.acme.r9`) with `roads`:

1. `acme.r9` submits `edge01`'s `static_x25519_pub[32]`, dial coordinates (`tcp!edge.acme.com!564` or `/net/mesh!<NodeId>`), and proof of domain control.
2. `roads` issues a 152-byte `MeshCert` with `cert_flags = 0x01` (`CertFlags::NODE`), `principal_uid = 0`, `domain_hash = roads_hash`, binding `edge01`'s `static_x25519_pub` and `node_id`.
3. `roads` publishes the signed gateway descriptor inside `/n/dom/<roads_domain>/domains/acme.r9/{edge01.cert, endpoints}`.

Any user (anonymous or `roads`-enrolled) mounting or caching `/n/dom/<roads_domain>/domains/` resolves and cryptographically verifies `edge01.acme.r9`'s static X25519 public key against `roads`'s `ca.pub` before sending a single packet to `acme.r9`, achieving 1-RTT mutual/server-authenticated `9P2000.aead` setup without WebPKI TLS wrappers.

---

## 4. Enrollment, Co-Signing & Proof-of-Possession Lifecycle

`roads` reuses Plan r9's `enrollsrv` (`R9EB1` / `R9QR1`) mechanics extended with an explicit **Central Arbitration & Co-Signing Gate**:

1. **Identity Proofing & Claim Request:**
   * **Individual / Public Enrollment:** The applicant submits required identity evidence over an authenticated channel alongside a 64-byte `build_ticket_claim_body` binding their locally generated `static_x25519_pub[32]`. Private keys (`!priv`) **NEVER** leave the user's `factotum`.
   * **B2B / Consortium Co-Signed Enrollment:** In a shared arbitrator (`litho-jv.roads`), an enrollment request enters `/adm/arbitration/pending/<req_id>` on the `roads` authority node. Designated administrators from each required partner domain inspect the principal's identity and requested `roads` claim bits (`groups_mask_le`) and submit signed approval shares (or FROST partial signatures).
2. **Central Issuance (`PENDING_POP`):** Once the operator policy or co-signing threshold is met, `roads` assigns `(roads_uid, serial_id)`, emits the 500-byte `R9EB1` `EnrollBundle` (or `R9QR1` camera QR payload for `r9term` mobile clients), and records `serial_id` in `PENDING_POP`.
3. **Handshake Proof-of-Possession (Anti-Key-Squatting):** On the user's initial 1-RTT `Noise_IKpsk2` mount to `roads` (to bind `/n/dom/<roads_domain>/`), completing `es` and `ss` Diffie-Hellman key agreement proves possession of `!priv` matching `static_x25519_pub`, flipping `serial_id` from `PENDING_POP` to `ACTIVE`. Unclaimed `PENDING_POP` serials automatically expire into `revoked.roar` without burning the applicant's `roads_uid`.

### 4.1 Privacy Modes: Accountable vs. Pairwise Unlinkable Credentials

`roads` supports two certificate issuance modes controlled by provider policy:

* **Mode 1 — Portable Accountable Certificate (Default):** One `MeshCert` per `(user, roads_provider)`. Visited domains observe a consistent `(roads_hash, roads_uid, serial_id)`, enabling per-principal RBAC overrides (`principalOverrides`), audit trails, and persistent cross-session workspace ownership, while `Noise_IKpsk2` conceals the certificate from passive wire observers.
* **Mode 2 — Pairwise Domain-Scoped Sub-Tickets (Privacy-Preserving):** For public `roads` TLDs where cross-site correlation by visited servers is undesirable, an already-enrolled user requests a target-scoped leaf certificate over their authenticated `/n/dom/<roads_domain>/issue_pairwise` file using a fresh X25519 keypair and pairwise `serial_id` with `roads_uid = 0`. Two independent domains cannot link the user by public key, `NodeId`, or UID, yet `roads` retains the encrypted vault mapping `{master_uid -> RoaringBitmap<pairwise_serial>}` so revoking the master identity still populates all issued pairwise serials into `revoked.roar`, and any individual domain can still ban that user's pairwise `serial_id` locally.

---

## 5. Graduated Connectivity & Capability Amplification

`roads` treats verified identity as a **capability amplifier** rather than a wall blocking anonymous access. Public `exportfs` gateways terminate three privilege tiers on port `564` using the existing `ClientAuthPayload` (`16B` header + `152B` `MeshCert`) in `Noise_IKpsk2` Message 1:

| Tier | `Msg1` Credential State | Responder Verification Path | Minted `CapGrant` (`Msg2`) | Permitted `9P2000.aead` Operations |
| :--- | :--- | :--- | :--- | :--- |
| **Tier 0: Anonymous** | `AUTH_FLAG_HAS_CERT = 0` (`MeshCert::empty()`); ephemeral/unpinned `s_c` | Skips cert verify; assigns `ANON_UID` (`0xFFFF_FFFF`), `serial = 0` | `groups_mask = local_anon_mask` (or `0x0`) | `Immutable` (`0x20`) reads via zero-RAM `StatelessCap` (`EXT_STATELESS_CAP`); strict `EXT_STREAM_PRIO` rate/credit limits; zero `StatefulHandle` write allocations |
| **Tier 1: `roads`-Verified** | `AUTH_FLAG_HAS_CERT = 1`; `cert.domain_hash` matches trusted `roads` entry | Verifies `roads` Ed25519 sig, rejects `AUTHORITY` (`0x04`), checks `roads/revoked.roar` & local `<roads>.deny.roar` | `uid = 0x8000_0000 \| slot`; `groups_mask = rbac_resolve(roads_hash, claims, uid) & ceiling` | `StatefulHandle` generational slab slots, `QTLEASED` (`0x40`) coherent read/write caching, mutable `Fossil` dropboxes/forums, `chat-rs` rooms, authorized `#G` / `cpusrv` queues |
| **Tier 2: Domain Native** | `AUTH_FLAG_HAS_CERT = 1`; `cert.domain_hash == local_domain_hash` | Verifies against internal `da01` / `enroll01` chain & local `/n/dom/<dom>/revoked.roar` | Native `principal_uid` (`< 0x8000_0000`) and native `groups_mask` | Full internal domain resources, home directories, private enclaves, administrative control files, live process/VM migration (`migd`) |

### 5.1 Step-Up Authentication Over Pooled Channels

Because `9P2000.aead` separates channel encryption (`S_session`) from per-request user authorization (`EXT_CAP_TOKEN` in `ExtMask` bit `1`), a client node **MAY** mount a remote public domain at **Tier 0 (Anonymous)** by default—browsing public `QTIMMUTABLE` trees with complete unlinkability—and execute an in-channel `Tauth` exchange using its `roads` `MeshCert` only when walking into a restricted path or opening a mutable resource (`Eperm` step-up trigger gated by `/mnt/factotum/confirm`).

---

## 6. Domain-Side Sovereign Boundary & RBAC Integration Seam

A domain trusting one or more `roads` providers **MUST NEVER** pass `cert.principal_uid_le` or `cert.groups_mask_le` directly into `CapGrant`. Instead, `factotum` and `exportfs` enforce a four-stage sovereign boundary during `Msg1 -> Msg2` evaluation (whose binary policy table and evaluation rules are detailed in the companion RBAC specification):

1. **Trusted Provider Lookup & Signature Check:** Look up `cert.domain_hash` in the domain's trusted `roads` registry (`/n/dom/<local_dom>/federation/providers`). If absent or disabled, reject with `CertError::UntrustedProvider`. Verify `(cert.cert_flags & CertFlags::AUTHORITY) == 0`, epoch bounds, `node_id` binding to `s_c`, and the Ed25519 signature under `(roads_hash, issuer_key_id)`.
2. **Dual-Bitmap $\mathcal{O}(1)$ CRL Gate:**
   * Check `cert.serial_id` (and `cert.principal_uid` if non-zero) against the cached `roads` provider CRL (`/n/dom/<local_dom>/federation/<roads_name>.revoked.roar`).
   * Check `cert.serial_id` and `cert.principal_uid` against the domain administrator's local per-provider deny bitmap (`/n/dom/<local_dom>/federation/<roads_name>.deny.roar`).
3. **RBAC Claim-to-Role Translation & Hard Ceiling:** Pass `(roads_hash, cert.principal_uid, cert.groups_mask)` into the local RBAC evaluator (`/n/dom/<local_dom>/rbac.policy`) to resolve assigned local roles into `resolved_local_groups`, then enforce:
   $$\mathtt{effective\_groups} = \mathtt{resolved\_local\_groups} \mathbin{\&} \mathtt{provider.allowed\_local\_mask}$$
   Internal administrative bits (e.g., `secops`) excluded from `allowed_local_mask` can **never** be granted by an external `roads` certificate, even under total `roads` key compromise.
4. **Federated UID Partitioning (`0x8000_0000` High-Bit Isolation):** Native domain principals occupy UIDs `0x0000_0000 ..= 0x7FFF_FFFE`. Federated `roads` principals are mapped into the upper partition `0x8000_0000 ..= 0xFFFF_FFFE` (derived deterministically or via explicit admin RBAC binding, reserving `0xFFFF_FFFF` for `ANON_UID`), guaranteeing zero file-owner (`chmod 600`) collisions with local domain users on `fossil01`.

### 6.1 Provider Context Tracking on Active `EXT_CAP_TOKEN` Grants

In `Msg2`, the responder mints the 32-byte `EXT_CAP_TOKEN` over the translated local identity and current `rbac_policy_epoch`:

$$\mathtt{cap\_token} = \text{Keyed\_BLAKE3}\bigl(\mathtt{cap\_secret},\ \text{"r9 ext cap token"},\ s_c \parallel \mathtt{mapped\_uid} \parallel \mathtt{serial} \parallel \mathtt{effective\_groups} \parallel \mathtt{provider\_slot} \parallel \mathtt{epoch}\bigr)$$

`exportfs` stores `provider_slot: u16` (`0` = native domain, `1..=65534` = trusted `roads` provider index, `0xFFFF` = anonymous) in its active capability descriptor table so per-transaction wire validation checks the matching provider's `revoked.roar`, `.deny.roar`, and `provider_enabled` flag in $\mathcal{O}(1)$ time.

---

## 7. Three-Tier $\mathcal{O}(1)$ Revocation & Defederation Matrix

Revocation across an internet-scale identity fabric **MUST** take effect immediately on both new handshakes and already-mounted `9P2000.aead` sessions without waiting for certificate epoch expiry and without severing pooled node-to-node transport sockets used by other valid users.

| Revocation Scope | Initiating Authority | Mutated Artifact | Propagation Mechanism | Live Enforcement Effect |
| :--- | :--- | :--- | :--- | :--- |
| **1. Global User Revocation** | `roads` Operator (or Co-Signing Quorum) | `/n/dom/<roads>/revoked.roar` (`SignedCrlHeader`, `crl_seq + 1`) | `Tlease_revoke` (`134`) pushed over `MeshLane::Control` to all subscribed domain `da01` / `exportfs` mirrors | New `Noise_IKpsk2` handshakes fail; active `EXT_CAP_TOKEN` requests with `(provider_slot, serial_id)` fail in $\mathcal{O}(1)$ with `Eperm`; active `QTLEASED` file leases for that `client_id` are fenced |
| **2. Single-User Domain Ban** | Local Domain Admin (`da01`) | `/n/dom/<dom>/federation/<roads>.deny.roar` (`SignedCrlHeader`, `crl_seq + 1`) | Intra-domain `QTLEASED` invalidation to all local `exportfs`, `fossil`, and `cpusrv` nodes | User is cut off across `acme.r9` in $\mathcal{O}(1)$ time while retaining valid `roads` access to all other domains on the internet |
| **3. Full Provider Defederation** | Local Domain Admin (`da01`) | `/n/dom/<dom>/rbac.policy` (unsets `provider_enabled` or removes `provider_slot`; increments `policy_epoch`) | Intra-domain `QTLEASED` invalidation via `r9-rebuild switch` / `domctl federate revoke` | Every active `EXT_CAP_TOKEN` tagged with `provider_slot` fails immediately on its next `9P2000.aead` transaction; zero new handshakes accepted from that `roads` CA |

### 7.1 CRL Mirror Availability & Partition Behavior

Domain `da01` nodes mirror each trusted `roads` provider's `revoked.roar` file locally into `/n/dom/<local_dom>/federation/<roads_name>.revoked.roar` under `QTLEASED` (`0x40`) coherence so edge `exportfs` instances never block incoming user handshakes on synchronous WAN RPCs to `roads`. Each provider entry in `/cfg/r9/configuration.nix` configures a `maxCrlStalenessSec` policy:
* **`failClosed` (Recommended for B2B / High-Assurance `roads`):** If the `roads` CRL mirror remains unreachable past `maxCrlStalenessSec`, new Tier 1 handshakes from that provider are temporarily refused (or downgraded to Tier 0 Anonymous) until a fresh `SignedCrlHeader` timestamp is verified.
* **`softGrace` (Optional for Public Civic `roads`):** Continues honoring the last verified `SignedCrlHeader` up to an absolute grace ceiling during wide-area routing partitions.

---

## 8. `/n/dom/` Namespace Layout & Cross-Domain Resource Discovery

### 8.1 `roads` Authority Namespace (`/n/dom/<roads_domain>/`)

Every `roads` instance exports a canonical read-mostly (`QTIMMUTABLE` / `QTLEASED`) 9P2000.aead directory tree:

```text
/n/dom/<roads_domain>/
├── ca.pub                          (QTIMMUTABLE) 32B Ed25519 root verification key(s)
├── manifest                        (QTLEASED)    Provider metadata, claim bit schema, epoch clock
├── revoked.roar                    (QTLEASED)    144B SignedCrlHeader + RoaringBitmap of revoked serials/UIDs
├── domains/                        (QTLEASED)    Registered public domains trusting this `roads` fabric
│   └── <member_domain>/
│       ├── edge01.cert             (QTIMMUTABLE) 152B `roads`-signed CertFlags::NODE gateway cert
│       └── endpoints               (QTLEASED)    Dial strings (`tcp!edge.acme.com!564`, `mesh!<NodeId>`)
├── services/                       (QTLEASED)    Orthogonal categorical service index
│   └── <res_class>/                (e.g., `venti`, `fossil`, `gpu`, `chat`, `dataset`)
│       └── <res_instance>/
│           └── <domain>!<node_hex> (QTLEASED)    Signed resource record, required `roads` claim mask, dial path
└── peers/                          (QTLEASED)    Optional opt-in peer `.cert` directory (omitted on privacy TLDs)
```

### 8.2 Participating Domain Federation Tree (`/n/dom/<local_domain>/federation/`)

Inside an enterprise or personal domain (`acme.r9`), `da01` projects synchronized federation artifacts to all internal service nodes:

```text
/n/dom/acme.r9/
├── rbac.policy                     (QTLEASED)    Signed compiled RBAC role/claim/ceiling binary table
└── federation/
    ├── litho-jv.roads.pub          (QTIMMUTABLE) Pinned 32B Ed25519 root public key
    ├── litho-jv.roads.revoked.roar (QTLEASED)    Mirrored upstream `roads` CRL
    └── litho-jv.roads.deny.roar    (QTLEASED)    Local domain-admin per-provider ban bitmap
```

### 8.3 Signed Cross-Domain Service Announcements

While link-local `MeshBeaconV1` (`R9MSH1`, 208 bytes) discovers intra-domain hardware on `239.9.9.9:9999` / `ff02::9:9`, wide-area cross-domain resources register into `/n/dom/<roads_domain>/services/{res_class}/{res_instance}/` when a domain registers its public gateway certificate. Client processes holding a credential for `<roads_domain>` can union-mount resources across an entire category—leveraging `port/src/union.rs` Roaring `entry_hashes` filters and `MNT_MESH_SOFT` (`FrameFlags::SOFT_MOUNT`) so degraded external organizations never stall local namespace walks.

---

## 9. `factotum` Control Interface & Declarative `r9-nixcfg` Schema

### 9.1 `factotum` Key Verbs (`/mnt/factotum/ctl`)

`sys/src/libstd_r9/examples/factotum` supports `roads` identities and provider trust anchors using clean extensions of its existing key tuples (never echoing `!`-prefixed private attributes on readback):

```text
# Client: Load `roads` root CA and personal `roads`-enrolled X25519 identity
key proto=mesh_ca dom=litho-jv.roads kid=1 pub=<64-hex>
key proto=noise_ik dom=litho-jv.roads user=larry !priv=<64-hex> cert=<304-hex>

# Client: Authorize `factotum` to present `litho-jv.roads` identity when dialing `foundry.r9`
# (`mode=auto` presents in Msg1; `mode=stepup` starts anonymous and prompts via /mnt/factotum/confirm)
key proto=roads_bind target_dom=foundry.r9 via_roads=litho-jv.roads mode=auto

# Server (`edge01.acme.r9`): Register trusted `roads` provider and hard group ceiling
key proto=roads_trust roads_dom=litho-jv.roads slot=1 kid=1 pub=<64-hex> ceiling=0x0000000000003018
```

### 9.2 Declarative Node Configuration (`/cfg/r9/configuration.nix`)

Both `roads` authority nodes and participating domains configure federation declaratively through `r9-nixcfg` (`r9-rebuild switch`), keeping private keys sealed inside `r9nvram`:

```nix
# Example A: Exclusive Co-Signed `roads` Authority Node (`arb01.litho-jv.roads`)
{ config, lib, ... }:
{
  networking = {
    sysname = "arb01";
    domain = "litho-jv.roads";
  };

  mesh.roadsAuthority = {
    enable = true;
    arbitrationMode = "co-signed"; # "single-operator" | "co-signed"
    coSignThreshold = 2;
    partnerOperators = {
      "acme.r9"    = { operatorPub = "a81c4402..."; };
      "foundry.r9" = { operatorPub = "f3901b7e..."; };
    };
    # Named 64-bit claim vocabulary issued by this `roads` authority
    claims = {
      tapeout_eng = 0; # 0x0001
      mask_qa     = 1; # 0x0002
      compliance  = 2; # 0x0004
    };
  };
}
```

```nix
# Example B: Participating Domain (`edge01.acme.r9`) Trusting Multiple `roads` Providers
{ config, lib, ... }:
{
  networking = {
    sysname = "edge01";
    domain = "acme.r9";
  };

  mesh.federation = {
    allowAnonymousTier0 = true;
    roadsProviders = {
      "litho-jv.roads" = {
        slot = 1;
        caKid = 1;
        rootCaPub = "9b71c40e...";
        crlEndpoints = [ "tcp!arb01.litho-jv.roads!564" ];
        crlFailurePolicy = "failClosed";
        maxCrlStalenessSec = 300;
        allowedGroupsCeiling = [ "jv_tapeout" "gpu_infer" "archive" "audit" ];
      };

      "commons.roads" = {
        slot = 2;
        caKid = 1;
        rootCaPub = "3d08a1f2...";
        crlEndpoints = [ "tcp!dir.commons.roads!564" ];
        crlFailurePolicy = "softGrace";
        maxCrlStalenessSec = 3600;
        allowedGroupsCeiling = [ "pub_discuss" "archive" ];
      };
    };
  };
}
```

---

## 10. Security Considerations

1. **Blast-Radius Containment Under `roads` Compromise:** Because participating domains reject `CertFlags::AUTHORITY` (`0x04`) on federated credentials, partition federated UIDs into `0x8000_0000 | slot`, and bitwise-AND all RBAC outputs with `provider.allowed_local_mask`, a completely compromised `roads` signing key can never escalate to internal domain groups (`secops`, `dev`), spoof a native domain user's file ownership, or mint sub-CAs. Defederating the compromised provider requires flipping one `provider_enabled` bit in `rbac.policy`.
2. **Passive Wire Confidentiality:** `Noise_IKpsk2` encrypts the initiator's static X25519 key `s_c` under `es` and encrypts the 168-byte `ClientAuthPayload` (containing the `roads` `MeshCert`) under both `es` and `ss`. Passive network observers and intermediate `MeshRouteHeader` relays cannot determine which `roads` provider a client belongs to, which `roads_uid` they hold, or whether the session is Tier 0 Anonymous vs. Tier 1 Verified.
3. **Cross-Provider Serial & UID Isolation:** Because `serial_id` (`u32`) and `principal_uid` (`u32`) namespaces are independent across distinct `roads` authorities, all domain-side CRL bitmaps (`.revoked.roar`, `.deny.roar`) and RBAC overrides **MUST** be keyed per `provider_slot` / `roads_hash`, never merged into a single global `u32` bitmap.
4. **Sybil & Memory Exhaustion Resistance:** Restricting Tier 0 Anonymous sessions to `StatelessCap` (`EXT_STATELESS_CAP`) and bounded stream credits ensures unverified internet traffic consumes zero slots in `ds/src/slab.rs` (`StatefulHandle`) and zero entries in `ClientSet` lease trackers.

---

## 11. Verification Gate Pins

Implementations of `roads` across `crypto/`, `port/src/exportfs.rs`, `sys/src/libstd_r9/examples/factotum/`, and `sys/src/libstd_r9/examples/domctl/` **SHALL** pass the following deterministic verification gates on both `x86_64` and `aarch64`:

* `roads_cert_rejects_authority_flag_on_federated_ingress`: Verifies that a `MeshCert` signed by a trusted `roads` root key but carrying `CertFlags::AUTHORITY` (`0x04`) is rejected fail-closed during `Msg1` verification.
* `roads_ceiling_blocks_compromised_provider_from_internal_secops`: Verifies that a `roads` certificate asserting `groups_mask_le = u64::MAX` never lights up any bit outside `provider.allowed_local_mask` in the minted `CapGrant`.
* `roads_uid_high_bit_partition_prevents_local_owner_collision`: Verifies that a federated user with `roads_uid = 1001` cannot read or mutate a `0600` file owned by native domain user `larry` (`uid = 1001`).
* `roads_tier0_anonymous_mounts_immutable_stateless_and_blocks_stateful_write`: Verifies single-port coexistence of anonymous `StatelessCap` reads alongside `Eperm` rejection on `Tcreate` / `StatefulHandle` allocation, followed by clean in-band `Tauth` step-up to Tier 1.
* `roads_three_tier_roaring_revocation_cuts_off_live_ext_cap_token`: Exercises (1) upstream `roads/revoked.roar` `Tlease_revoke`, (2) local `<roads>.deny.roar` single-user ban, and (3) `provider_enabled = false` full provider defederation, confirming $\mathcal{O}(1)$ `Eperm` cutoff on active `EXT_CAP_TOKEN` sessions while preserving pooled transport sockets for unaffected users.
* `roads_cosigned_threshold_cert_verifies_identically_in_no_std_cert_rs`: Confirms that a 2-of-2 FROST co-signed `litho-jv.roads` `MeshCert` and `SignedCrlHeader` validate cleanly through unmodified `crypto::cert::MeshCert::verify`.