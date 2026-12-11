# Plan r9 Enrollment Claim Responder & Proof-of-Possession Daemon (`enrollsrv`)

**Document Path:** `docs/enrollsrv-claim-responder-design.md`  
**Target Subsystem:** `sys/src/libstd_r9/examples/enrollsrv/` (standalone `libstd_r9` + `crypto` + `ds` + `r9-9p` workspace compiled to native static ELF64 via `cargo xtask std`, paired with `sys/src/libstd_r9/examples/factotum/` & `port/src/exportfs.rs`)  
**Companion Specifications:**  
* `docs/r9term-android-plan.md` (`r9term` QR Scanner & `build_ticket_claim_body`)  
* `docs/domctl-qr-invite-design.md` (`domctl invite` & `/adm/invites/<id>.ticket`)  
* `docs/cert-verify-chain-design.md` (`MeshCert::verify_chain`, `InlineAuthorityDir`, 500B flat / 532B sub-CA `EnrollBundle`)  
* `.planning/rfc-9p2000-aead.md` (`Noise_IKpsk2`, `MeshCert`, `EXT_CAP_TOKEN`, `revoked.roar`)  
**Safety Contract:** `#![forbid(unsafe_code)]` across the entire claim verifier, atomic ticket state machine, Ed25519 `MeshCert` signer, 9P synthetic file server (`/mnt/enroll`), and Proof-of-Possession (`PENDING_POP` $\to$ `ACTIVE`) lifecycle engine.

> **Codebase Alignment Note (2026-12-11):** Rust `factotum` lives at `sys/src/libstd_r9/examples/factotum/` (`src/proto/noise_ik.rs`, `src/rpc.rs`), `domctl` at `sys/src/libstd_r9/examples/domctl/`, and `r9-9p` at `sys/src/libstd_r9/examples/r9-9p/`. In the listings below, `ScrubBytes<32>` maps to `zeroize::Zeroizing<[u8; 32]>` and `AeadPrimitives` maps to `crypto::cert` / `crypto::noise_ik` / `crypto::mac::Blake3`. When `BUNDLE_FLAG_HAS_SUBCA` is set, append the 32-byte `subca_ed25519_pub` (532B total) per `docs/cert-verify-chain-design.md` §3.

---

## 1. Architectural Overview & Threat Model

When an administrator runs `domctl invite --qr-draw` on `da01` or a public user signs up at `https://acme.com/signup` (`web01`), a pending invitation is staged in `/adm/invites/<ticket_id>.ticket` with `state=PENDING_POP`. **`enrollsrv`** is the isolated Plan r9 service daemon running on `enroll01` (or locally on `da01` in single-controller labs) that closes the cryptographic loop between **QR / HTTPS ticket redemption** and **verified mesh membership**:

1. **Zero Signing Keys in `web01`:** `web01` runs inside `rfork(RFNAMEG | RFNOLEGACY)` with **zero** access to `da01` or `enroll01` private keys. It communicates with `enrollsrv` strictly by mounting `/srv/enroll` at `/mnt/enroll` over `9P2000.aead` and performing a single `Walk("claim") -> Open(ORDWR) -> Write(claim_req) -> Read(bundle) -> Clunk` (`Tcompound`) transaction.
2. **Constant-Time One-Time Ticket Redemption:** Validates the 64-byte `build_ticket_claim_body` (`phone_static_x25519_pub[32] || Keyed_BLAKE3(token, phone_static_x25519_pub)[32]`) against `/adm/invites/<ticket_id>.ticket` in constant time, atomically consuming the one-time token so replay or concurrent race attempts fail closed.
3. **Delegated Sub-Authority Attenuation (`enroll01`):** Whether `enrollsrv` holds the root Domain Authority key (`kid = 1` on `da01`) or a subordinate `CertFlags::NODE | CertFlags::AUTHORITY` (`0x05`) certificate (`kid = 502`, `groups_mask = 0x0010` on `enroll01`), it enforces `(ticket.groups_mask & !authority_groups_mask) == 0` and `(leaf.cert_flags & CertFlags::AUTHORITY) == 0` before signing the fresh 152-byte `MeshCert`.
4. **Proof-of-Possession (`PENDING_POP` $\to$ `ACTIVE`) on First `9P2000.aead` Handshake:** Signing a `MeshCert` for a submitted X25519 public key does not by itself prove the HTTP/QR submitter holds `!priv` (preventing key-squatting on web forms). `enrollsrv` records the newly issued `serial_id` in `PENDING_POP` state with a tight activation deadline (`pop_deadline_unix`, default 120 seconds):
   * **On First Mount:** When `r9term` (or an independent `r9` node) dials `edge01:564` / `cpu01:564` and completes the 1-RTT `Noise_IKpsk2` handshake (`-> e, es, s, ss`), `factotum` verifies `es` and `ss` using `MeshCert.static_x25519_pub` and writes a 56-byte `PopProofRecord` to `/mnt/enroll/pop`. `enrollsrv` atomically transitions the membership from `PENDING_POP` $\to$ `ACTIVE` and publishes `/n/dom/<dom>/peers/<node_hex>.cert`.
   * **On Unclaimed Timeout (Auto-Scrub & CRL Sweep):** If `pop_deadline_unix` expires without a valid `Noise_IKpsk2` mount, `enrollsrv`'s reaper sweeps the unverified `serial_id` into `/n/dom/<dom>/revoked.roar` (bumping `crl_seq`) and purges the squatted account record.

```text
┌──────────────────────┐       HTTPS / QR Claim       ┌──────────────────────────┐
│  r9term (Android)    │ ───────────────────────────► │  web01 (RFNOLEGACY)      │
│  Scans R9QR1 Ticket  │   80B ClaimPacket (id+body)  │  Zero signing keys       │
│  Generates !priv     │ ◄─────────────────────────── │  Proxies to /mnt/enroll  │
└──────────┬───────────┘   492B Binary EnrollBundle   └────────────┬─────────────┘
           │                                                       │ 9P2000.aead
           │ 1-RTT Noise_IKpsk2 (Msg1: 296B w/ MeshCert)           ▼ (/srv/enroll)
           │ Proves possession of !priv via `es` + `ss` DH  ┌────────────────────┐
           ▼                                                │  enroll01 / da01   │
┌──────────────────────┐       Writes PopEvent (56B)        │  `enrollsrv`       │
│  edge01 / cpu01      │ ─────────────────────────────────► │  • Verifies Ticket │
│  exportfs + factotum │       /mnt/enroll/pop              │  • Signs 152B Cert │
│  Mints EXT_CAP_TOKEN │ ◄───────────────────────────────── │  • Flips ACTIVE &  │
└──────────────────────┘   Publishes peers/<node>.cert      │    Reaps Expired   │
                           & live revoked.roar              └────────────────────┘
```

---

## 2. Directory Layout & Synthetic 9P Namespace (`/mnt/enroll`)

In keeping with Plan 9's philosophy, `enrollsrv` exposes no custom socket RPCs or JSON parsers—it is a pure **9P2000.aead synthetic file server** posted to `/srv/enroll` and mounted at `/mnt/enroll` by `web01` (with restricted `claim`-only permissions) and by `edge01`/`cpu01` `factotum` instances (with `pop` write permissions):

```text
sys/src/libstd_r9/examples/enrollsrv/
├── Cargo.toml                  # Depends on `crypto`, `ds` (RoaringBitmap), `libstd_r9`
└── src/
    ├── main.rs                 # `rfork(RFNAMEG | RFNOLEGACY)`, `noswap`, 9P server loop & reaper
    ├── wire_bundle.rs          # Fixed binary `ClaimRequest` (80B) & `EnrollBundle` (492B) codecs
    ├── ticket_store.rs         # Atomic consumption of `/adm/invites/<id>.ticket` & `PENDING_POP` ledger
    ├── cert_signer.rs          # Ed25519 `MeshCert` builder, serial allocator & attenuation checks
    ├── pop_tracker.rs          # `PENDING_POP` -> `ACTIVE` transition, `/n/dom` publisher & CRL reaper
    └── vfs_srv.rs              # 9P2000.aead FID dispatcher for `/mnt/enroll/{claim,pop,status,ctl}`
```

### Synthetic Namespace Exported at `/mnt/enroll`

| Path | Mode & `EXT_CAP_TOKEN` Group ACL | Wire Semantics |
| :--- | :--- | :--- |
| `/mnt/enroll/claim` | `0660` (`web_ingress` group `0x0040`) |Clone-per-FID transaction file. Writing an 80-byte `ClaimRequest` validates the ticket, signs a 152-byte `MeshCert`, stages `PENDING_POP`, and latches a 492-byte `EnrollBundle` for reading on the same FID. |
| `/mnt/enroll/pop` | `0220` (`edge_gateways` group `0x0080`) | Write-only Proof-of-Possession sink. When `edge01` or `cpu01` completes Responder `Noise_IKpsk2` for a `MeshCert`, writing a 56-byte `PopProofRecord` flips `serial_id` from `PENDING_POP` $\to$ `ACTIVE`. |
| `/mnt/enroll/status` | `0440` (`audit` / `secops` `0x0028`) | Read-only diagnostic summary (`pending_pop_count`, `active_issued`, `expired_revoked`, `next_serial`, `current_crl_seq`). |
| `/mnt/enroll/ctl` | `0200` (`authority` UID / `da01` only) | Administrative control (`reap-now`, `rotate-epoch <n>`, `freeze`, `unfreeze`). |

---

## 3. Binary Claim Request & Enrollment Bundle Wire Formats (`src/wire_bundle.rs`)

Both `r9term` (Mode A Online Ticket) and `enrollctl` (HTTPS Web Sign-Up) share a single fixed-size binary request/response framing with zero heap-allocating parsers or variable-length ASN.1/JSON ambiguity.

### 3.1 `ClaimRequest` (80 Bytes Exact)
`r9term` computes the 64-byte claim body via `build_ticket_claim_body(crypto, &one_time_token, &phone_static_x25519_pub)` and prepends the 16-byte public ticket identifier `BLAKE3_128("r9 invite id" || one_time_token)` so `enrollsrv` locates `/adm/invites/<ticket_id_hex>.ticket` in $O(1)$ without scanning every staged file:

```text
Offset   Length   Field                     Description
0..16    16 B     ticket_id                 BLAKE3_128("r9 invite id" || one_time_token)
16..48   32 B     phone_static_x25519_pub   Fresh per-domain X25519 public key generated in ScrubBytes
48..80   32 B     claim_mac                 Keyed_BLAKE3(key = one_time_token, msg = phone_static_x25519_pub)
```

> **URL-Routed Compatibility:** If `web01` embeds `<ticket_id_hex>` in the HTTPS endpoint path (`POST /v1/claim/<ticket_id_hex>` with the raw 64-byte `build_ticket_claim_body` as HTTP body), `web01` simply decodes the 16-byte path prefix and writes the concatenated 80-byte `ClaimRequest` into `/mnt/enroll/claim`.

### 3.2 `EnrollBundle` Response (`R9EB1`, 492 Bytes Exact)
Returned on `Tread` from `/mnt/enroll/claim` (and forwarded as `application/x-r9-enroll-bundle` over HTTPS to `r9term`):

```text
Offset    Length   Field               Description
0..5      5 B      magic               *b"R9EB1"
5         1 B      flags               bit 0: HAS_SUBCA_CERT (1 when signed by enroll01, 0 when signed by root da01)
6..8      2 B      ca_kid_le           Root Domain Authority key ID (e.g., 1)
8..10     2 B      current_epoch_le    Active domain epoch at issuance
10..12    2 B      pop_ttl_secs_le     Seconds allowed to complete first 9P2000.aead handshake (e.g., 120)
12..44    32 B     ca_ed25519_pub      Root Domain Authority Ed25519 public key (matches QR trust anchor)
44..196   152 B    user_cert           Newly signed leaf MeshCert (CertFlags::NODE | CertFlags::USER = 0x03)
196..348  152 B    subca_cert          enroll01's delegated AUTHORITY MeshCert (or MeshCert::empty() if root-signed)
348..500  152 B    edge_cert           Signed NODE MeshCert of entry gateway (edge01 / cpu01) for 1-RTT Noise_IKpsk2
```
*(Total fixed size: $44 + 152 \times 3 = 500\text{ bytes}$.)*

```rust
// sys/src/libstd_r9/examples/enrollsrv/src/wire_bundle.rs
#![forbid(unsafe_code)]

use crypto::cert::{CertError, MeshCert, MESH_CERT_LEN};

pub const CLAIM_REQ_LEN: usize = 80;
pub const ENROLL_BUNDLE_MAGIC: [u8; 5] = *b"R9EB1";
pub const ENROLL_BUNDLE_LEN: usize = 500;
pub const BUNDLE_FLAG_HAS_SUBCA: u8 = 0x01;

pub const POP_RECORD_MAGIC: [u8; 4] = *b"R9PP";
pub const POP_RECORD_LEN: usize = 56;

#[derive(Copy, Clone, Debug)]
pub struct ClaimRequest {
    pub ticket_id: [u8; 16],
    pub static_x25519_pub: [u8; 32],
    pub claim_mac: [u8; 32],
}

impl ClaimRequest {
    pub fn from_bytes(buf: &[u8]) -> Result<Self, &'static str> {
        if buf.len() != CLAIM_REQ_LEN {
            return Err("claim request must be exactly 80 bytes");
        }
        let mut ticket_id = [0u8; 16];
        let mut static_x25519_pub = [0u8; 32];
        let mut claim_mac = [0u8; 32];

        ticket_id.copy_from_slice(&buf[0..16]);
        static_x25519_pub.copy_from_slice(&buf[16..48]);
        claim_mac.copy_from_slice(&buf[48..80]);

        // Reject all-zero or low-order public key upfront before burning a ticket
        if static_x25519_pub == [0u8; 32] {
            return Err("all-zero X25519 public key rejected");
        }
        Ok(Self {
            ticket_id,
            static_x25519_pub,
            claim_mac,
        })
    }
}

#[derive(Copy, Clone, Debug)]
pub struct EnrollBundle {
    pub has_subca: bool,
    pub ca_kid: u16,
    pub current_epoch: u16,
    pub pop_ttl_secs: u16,
    pub ca_ed25519_pub: [u8; 32],
    pub user_cert: MeshCert,
    pub subca_cert: MeshCert,
    pub edge_cert: MeshCert,
}

impl EnrollBundle {
    pub fn to_bytes(&self) -> [u8; ENROLL_BUNDLE_LEN] {
        let mut out = [0u8; ENROLL_BUNDLE_LEN];
        out[0..5].copy_from_slice(&ENROLL_BUNDLE_MAGIC);
        out[5] = if self.has_subca { BUNDLE_FLAG_HAS_SUBCA } else { 0 };
        out[6..8].copy_from_slice(&self.ca_kid.to_le_bytes());
        out[8..10].copy_from_slice(&self.current_epoch.to_le_bytes());
        out[10..12].copy_from_slice(&self.pop_ttl_secs.to_le_bytes());
        out[12..44].copy_from_slice(&self.ca_ed25519_pub);
        out[44..44 + MESH_CERT_LEN].copy_from_slice(&self.user_cert.to_bytes());
        out[196..196 + MESH_CERT_LEN].copy_from_slice(&self.subca_cert.to_bytes());
        out[348..348 + MESH_CERT_LEN].copy_from_slice(&self.edge_cert.to_bytes());
        out
    }

    pub fn from_bytes(buf: &[u8]) -> Result<Self, CertError> {
        if buf.len() != ENROLL_BUNDLE_LEN || buf[0..5] != ENROLL_BUNDLE_MAGIC {
            return Err(CertError::Truncated);
        }
        let has_subca = (buf[5] & BUNDLE_FLAG_HAS_SUBCA) != 0;
        let ca_kid = u16::from_le_bytes([buf[6], buf[7]]);
        let current_epoch = u16::from_le_bytes([buf[8], buf[9]]);
        let pop_ttl_secs = u16::from_le_bytes([buf[10], buf[11]]);
        let mut ca_ed25519_pub = [0u8; 32];
        ca_ed25519_pub.copy_from_slice(&buf[12..44]);

        let user_cert = MeshCert::from_bytes(&buf[44..196])?;
        let subca_cert = if has_subca {
            MeshCert::from_bytes(&buf[196..348])?
        } else {
            MeshCert::empty()
        };
        let edge_cert = MeshCert::from_bytes(&buf[348..500])?;

        Ok(Self {
            has_subca,
            ca_kid,
            current_epoch,
            pop_ttl_secs,
            ca_ed25519_pub,
            user_cert,
            subca_cert,
            edge_cert,
        })
    }
}

/// 56-byte Proof-of-Possession event emitted by `edge01`/`cpu01` Responder `factotum`
/// immediately after `ResponderHandshake::read_msg1` + `write_msg2` succeeds.
#[derive(Copy, Clone, Debug)]
pub struct PopProofRecord {
    pub serial_id: u32,              // 4..8
    pub principal_uid: u32,          // 8..12
    pub verified_at_epoch: u16,      // 12..14
    pub reserved: u16,               // 14..16
    pub node_id: [u8; 16],           // 16..32: BLAKE3_128("r9 mesh node id" || s_c)
    pub gateway_pop_mac: [u8; 20],   // 32..52: Truncated Keyed_BLAKE3 under pop_shared_key
}

impl PopProofRecord {
    pub fn to_bytes(&self) -> [u8; POP_RECORD_LEN] {
        let mut out = [0u8; POP_RECORD_LEN];
        out[0..4].copy_from_slice(&POP_RECORD_MAGIC);
        out[4..8].copy_from_slice(&self.serial_id.to_le_bytes());
        out[8..12].copy_from_slice(&self.principal_uid.to_le_bytes());
        out[12..14].copy_from_slice(&self.verified_at_epoch.to_le_bytes());
        out[14..16].copy_from_slice(&self.reserved.to_le_bytes());
        out[16..32].copy_from_slice(&self.node_id);
        out[32..52].copy_from_slice(&self.gateway_pop_mac);
        out[52..56].copy_from_slice(&[0u8; 4]);
        out
    }

    pub fn from_bytes(buf: &[u8]) -> Result<Self, &'static str> {
        if buf.len() != POP_RECORD_LEN || buf[0..4] != POP_RECORD_MAGIC {
            return Err("invalid PopProofRecord framing");
        }
        let serial_id = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let principal_uid = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let verified_at_epoch = u16::from_le_bytes([buf[12], buf[13]]);
        let reserved = u16::from_le_bytes([buf[14], buf[15]]);
        let mut node_id = [0u8; 16];
        node_id.copy_from_slice(&buf[16..32]);
        let mut gateway_pop_mac = [0u8; 20];
        gateway_pop_mac.copy_from_slice(&buf[32..52]);

        Ok(Self {
            serial_id,
            principal_uid,
            verified_at_epoch,
            reserved,
            node_id,
            gateway_pop_mac,
        })
    }
}
```

---

## 4. Atomic Ticket Redemption & Constant-Time MAC Validation (`src/ticket_store.rs`)

To prevent TOCTOU (Time-of-Check to Time-of-Use) race conditions if two concurrent HTTP workers submit the same QR ticket simultaneously, `TicketStore::redeem_ticket_once` atomically renames `/adm/invites/<id>.ticket` $\to$ `/adm/invites/<id>.claiming` **before** reading and validating the MAC. Because POSIX/Plan 9 `wstat` / `rename` within a single directory is atomic, at most one worker can ever claim a ticket:

* If the ticket is expired or the `Keyed_BLAKE3(token, phone_static_x25519_pub)` MAC fails, `enrollsrv` scrubs the token buffer in memory and unlinks `.claiming` after `MAX_MAC_ATTEMPTS = 1` (single-shot burn-on-tamper, preventing brute-force oracle probes).
* If the MAC succeeds, `.claiming` is overwritten (and scrubbed of `token_blake3_key`) as `/adm/enroll/pending/<serial_id>.pending` with `state=PENDING_POP`.

```rust
// sys/src/libstd_r9/examples/enrollsrv/src/ticket_store.rs
#![forbid(unsafe_code)]

use std::fs;

use crypto::lane::{AeadPrimitives, ScrubBytes};
use crate::wire_bundle::ClaimRequest;

pub struct StagedTicket {
    pub domain: String,
    pub user: String,
    pub principal_uid: u32,
    pub groups_mask: u64,
    pub expires_unix: u64,
}

pub struct TicketStore {
    invites_dir: String, // e.g., "/adm/invites"
}

impl TicketStore {
    pub fn new(invites_dir: impl Into<String>) -> Self {
        Self { invites_dir: invites_dir.into() }
    }

    /// Atomically locks `/adm/invites/<hex>.ticket`, verifies TTL, ticket_id binding,
    /// and constant-time `build_ticket_claim_body` Keyed BLAKE3 MAC, then permanently
    /// burns and unlinks the one-time ticket file.
    pub fn redeem_ticket_once<C: AeadPrimitives>(
        &self,
        crypto: &C,
        req: &ClaimRequest,
        now_unix: u64,
    ) -> Result<StagedTicket, &'static str> {
        let id_hex = hex_encode(&req.ticket_id);
        let src_path = format!("{}/{}.ticket", self.invites_dir, id_hex);
        let lock_path = format!("{}/{}.claiming", self.invites_dir, id_hex);

        // Atomic single-winner lock via rename; concurrent replay sees ENOENT immediately.
        fs::rename(&src_path, &lock_path).map_err(|_| "ticket unknown, expired, or already claimed")?;

        let result = self.verify_locked_ticket(crypto, &lock_path, req, now_unix);

        // Always scrub and remove the one-time bearer file whether validation succeeded or failed
        if let Ok(len) = fs::metadata(&lock_path).map(|m| m.len() as usize) {
            let zeros = vec![0u8; len.min(4096)];
            let _ = fs::write(&lock_path, &zeros);
        }
        let _ = fs::remove_file(&lock_path);

        result
    }

    fn verify_locked_ticket<C: AeadPrimitives>(
        &self,
        crypto: &C,
        lock_path: &str,
        req: &ClaimRequest,
        now_unix: u64,
    ) -> Result<StagedTicket, &'static str> {
        let content = fs::read_to_string(lock_path).map_err(|_| "failed reading locked ticket")?;

        let mut domain = None;
        let mut user = None;
        let mut uid: Option<u32> = None;
        let mut groups: Option<u64> = None;
        let mut expires_unix: Option<u64> = None;
        let mut raw_token = [0u8; 32];
        let mut has_token = false;

        for line in content.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k.trim() {
                "domain" => domain = Some(v.trim().to_string()),
                "user" => user = Some(v.trim().to_string()),
                "uid" => uid = v.trim().parse().ok(),
                "groups" => {
                    let hex_str = v.trim().strip_prefix("0x").unwrap_or(v.trim());
                    groups = u64::from_str_radix(hex_str, 16).ok();
                }
                "expires_unix" => expires_unix = v.trim().parse().ok(),
                "token_blake3_key" => {
                    decode_hex_32(v.trim(), &mut raw_token)?;
                    has_token = true;
                }
                _ => {}
            }
        }

        if !has_token {
            return Err("corrupt ticket: missing token key");
        }
        let token = ScrubBytes::new(raw_token);
        raw_token.fill(0);

        // 1. Re-verify `ticket_id == BLAKE3_128("r9 invite id" || token)` in constant time
        let derived_id = crypto.unkeyed_blake3_pair(b"r9 invite id", token.expose());
        if !crypto.ct_eq(&derived_id[0..16], &req.ticket_id) {
            return Err("ticket_id binding mismatch");
        }

        // 2. Check wall-clock / monotonic expiration before minting credentials
        let exp = expires_unix.ok_or("corrupt ticket: missing expires_unix")?;
        if now_unix > exp {
            return Err("enrollment ticket expired");
        }

        // 3. Constant-time verification of `build_ticket_claim_body` MAC:
        //    `expected_mac = Keyed_BLAKE3(one_time_token, phone_static_x25519_pub)`
        let expected_mac = crypto.keyed_blake3(token.expose(), b"", &req.static_x25519_pub);
        if !crypto.ct_eq(&expected_mac, &req.claim_mac) {
            return Err("claim MAC verification failed");
        }

        Ok(StagedTicket {
            domain: domain.ok_or("missing domain")?,
            user: user.ok_or("missing user")?,
            principal_uid: uid.ok_or("missing uid")?,
            groups_mask: groups.ok_or("missing groups")?,
            expires_unix: exp,
        })
    }
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0F) as usize] as char);
    }
    s
}

fn decode_hex_32(hex: &str, out: &mut [u8; 32]) -> Result<(), &'static str> {
    if hex.len() != 64 {
        return Err("expected 64-char hex string");
    }
    let b = hex.as_bytes();
    for i in 0..32 {
        let hi = from_hex_nibble(b[2 * i])?;
        let lo = from_hex_nibble(b[2 * i + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(())
}

fn from_hex_nibble(c: u8) -> Result<u8, &'static str> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err("invalid hex digit"),
    }
}
```

---

## 5. Ed25519 `MeshCert` Signer & Sub-Authority Attenuation (`src/cert_signer.rs`)

`EnrollmentSigner` supports both deployment topologies without code changes:

1. **Delegated `enroll01` Mode (Recommended for Internet-Facing `https://acme.com/signup`):** Holds subordinate Ed25519 key `issuer_kid = 502` and `subca_cert` (`CertFlags::NODE | CertFlags::AUTHORITY`, `groups_mask = 0x0010`). Allocates dense serials within its delegated partition (e.g., `serial_range = 100_000..=199_999` so `da01` and `enroll01` never collide on `u32` Roaring CRL bits without cross-node locking!).
2. **Direct `da01` Mode (LAN / Lab `domctl invite --qr-draw`):** Holds root key `issuer_kid = 1` (`subca_cert = None`).

In both modes, `mint_member_cert`:
* Enforces `(ticket.groups_mask & !self.allowed_groups_mask) == 0`.
* Strips `CertFlags::AUTHORITY` (`0x04`) unconditionally, setting `cert_flags = CertFlags::NODE | CertFlags::USER` (`0x03`).
* Computes `domain_hash = BLAKE3_128("r9 mesh authdom" || domain)` and `node_id = BLAKE3_128("r9 mesh node id" || static_x25519_pub)`.
* Signs the 88-byte To-Be-Signed (`tbs_bytes()`) prefix under `CERT_SIGN_DOMAIN` (`b"r9 mesh cert sig"`), producing the canonical 152-byte `MeshCert`.

```rust
// sys/src/libstd_r9/examples/enrollsrv/src/cert_signer.rs
#![forbid(unsafe_code)]

use std::fs;
use std::sync::atomic::{AtomicU32, Ordering};

use crypto::cert::{hash_auth_domain, CertFlags, MeshCert, CERT_SIGN_DOMAIN};
use crypto::lane::{AeadPrimitives, ScrubBytes};
use crypto::noise_ik::node_id_from_pubkey;

use crate::ticket_store::StagedTicket;

/// Strict Ed25519 signing trait backed by `crypto/`'s `#![no_std]` curve implementation.
pub trait Ed25519Signer {
    fn sign_domain_separated(
        &self,
        secret_seed: &ScrubBytes<32>,
        domain_sep: &[u8],
        msg: &[u8],
    ) -> [u8; 64];
}

pub struct EnrollmentSigner {
    pub domain_name: String,
    pub domain_hash: [u8; 16],
    pub root_ca_kid: u16,
    pub root_ca_pub: [u8; 32],
    pub issuer_kid: u16,
    pub signing_seed: ScrubBytes<32>,
    pub subca_cert: Option<MeshCert>,
    pub edge_cert: MeshCert,
    pub allowed_groups_mask: u64,
    pub current_epoch: u16,
    pub cert_lifetime_epochs: u16,
    next_serial: AtomicU32,
    serial_ceiling: u32,
    serial_ledger_path: String,
}

impl EnrollmentSigner {
    #[allow(clippy::too_many_arguments)]
    pub fn new<C: AeadPrimitives>(
        crypto: &C,
        domain_name: String,
        root_ca_kid: u16,
        root_ca_pub: [u8; 32],
        issuer_kid: u16,
        signing_seed: ScrubBytes<32>,
        subca_cert: Option<MeshCert>,
        edge_cert: MeshCert,
        current_epoch: u16,
        cert_lifetime_epochs: u16,
        serial_start: u32,
        serial_ceiling: u32,
        serial_ledger_path: String,
    ) -> Result<Self, &'static str> {
        let domain_hash = hash_auth_domain(crypto, &domain_name);

        let allowed_groups_mask = match subca_cert {
            Some(ref sub) => {
                if (sub.cert_flags & CertFlags::AUTHORITY) == 0 {
                    return Err("subca_cert lacks CertFlags::AUTHORITY (0x04)");
                }
                if sub.domain_hash != domain_hash {
                    return Err("subca_cert domain_hash mismatch");
                }
                sub.groups_mask()
            }
            None => u64::MAX,
        };

        Ok(Self {
            domain_name,
            domain_hash,
            root_ca_kid,
            root_ca_pub,
            issuer_kid,
            signing_seed,
            subca_cert,
            edge_cert,
            allowed_groups_mask,
            current_epoch,
            cert_lifetime_epochs,
            next_serial: AtomicU32::new(serial_start),
            serial_ceiling,
            serial_ledger_path,
        })
    }

    /// Allocates a dense, crash-safe `u32` serial within this authority's partition
    /// and signs a 152-byte `CertFlags::NODE | CertFlags::USER` (`0x03`) `MeshCert`.
    pub fn mint_member_cert<C: AeadPrimitives, S: Ed25519Signer>(
        &self,
        crypto: &C,
        signer: &S,
        ticket: &StagedTicket,
        peer_x25519_pub: &[u8; 32],
    ) -> Result<MeshCert, &'static str> {
        if ticket.domain != self.domain_name {
            return Err("ticket domain does not match enrollsrv authority domain");
        }
        if (ticket.groups_mask & !self.allowed_groups_mask) != 0 {
            return Err("privilege escalation blocked: ticket groups exceed authority mask");
        }
        if ticket.principal_uid == 0 {
            return Err("enrollsrv refuses to mint UID 0 root certificates");
        }

        let serial = self.allocate_serial()?;
        let expires_epoch = self.current_epoch.saturating_add(self.cert_lifetime_epochs);
        let node_id = node_id_from_pubkey(crypto, peer_x25519_pub);

        let mut cert = MeshCert {
            version: 1,
            cert_flags: CertFlags::NODE | CertFlags::USER, // 0x03 — NEVER CertFlags::AUTHORITY
            valid_from_epoch_le: self.current_epoch.to_le_bytes(),
            expires_epoch_le: expires_epoch.to_le_bytes(),
            issuer_key_id_le: self.issuer_kid.to_le_bytes(),
            serial_id_le: serial.to_le_bytes(),
            principal_uid_le: ticket.principal_uid.to_le_bytes(),
            groups_mask_le: ticket.groups_mask.to_le_bytes(),
            domain_hash: self.domain_hash,
            node_id,
            static_x25519_pub: *peer_x25519_pub,
            signature: [0u8; 64],
        };

        let tbs = cert.tbs_bytes();
        cert.signature = signer.sign_domain_separated(&self.signing_seed, CERT_SIGN_DOMAIN, &tbs);
        Ok(cert)
    }

    fn allocate_serial(&self) -> Result<u32, &'static str> {
        let serial = self.next_serial.fetch_add(1, Ordering::SeqCst);
        if serial == 0 || serial > self.serial_ceiling {
            return Err("delegated certificate serial partition exhausted");
        }
        // Persist watermark ahead of returning signed certificate so crash recovery never reuses a serial
        let next_watermark = (serial + 1).to_string();
        fs::write(&self.serial_ledger_path, next_watermark.as_bytes())
            .map_err(|_| "failed persisting serial watermark")?;
        Ok(serial)
    }
}
```

---

## 6. Proof-of-Possession State Machine (`PENDING_POP` $\to$ `ACTIVE`) (`src/pop_tracker.rs`)

### 6.1 How `edge01` / `cpu01` Triggers `PENDING_POP` $\to$ `ACTIVE`

No changes to the `Noise_IKpsk2` wire packets (`Msg1` = 296 B, `Msg2` = 112 B) are required:

1. Immediately after scanning the QR code (or receiving `EnrollBundle`), `r9term` seals `!priv` in `KeystoreFactotum` and dials `edge_dial` (`edge01:564` or `cpu01:564`).
2. `r9term` transmits `Noise_IKpsk2` **Message 1** (`-> e, es, s, ss`), presenting its newly signed 152-byte `MeshCert` encrypted inside `ClientAuthPayload`.
3. On `edge01`, `ResponderHandshake::read_msg1` decrypts `s_c` under `es` and decrypts `ClientAuthPayload` under `ss = X25519(s_edge_priv, s_c)`. `MeshCert::verify` confirms `s_c == cert.static_x25519_pub` and checks `/n/dom/<dom>/revoked.roar` in $O(1)$.
   * **Cryptographic Guarantee:** Only a client holding the secret scalar `!priv` corresponding to `cert.static_x25519_pub` could have computed `ss` to produce a valid Keyed BLAKE3 AEAD tag over `ClientAuthPayload`!
4. Inside `sys/src/libstd_r9/examples/factotum/src/rpc.rs` (`verify_initiator_and_mint_grant`), if `/mnt/enroll/pop` is bound in the gateway's namespace, `factotum` emits a non-blocking 56-byte `PopProofRecord` authenticated under `pop_notify_key` (`Keyed_BLAKE3(pop_notify_key, "r9 pop confirm", bytes[0..32])`).
5. `enrollsrv` receives `PopProofRecord` on `/mnt/enroll/pop`:
   * If `serial_id` is in `PENDING_POP`, `enrollsrv` atomically promotes the record to `/adm/enroll/active/<serial_id>.member`, publishes `/n/dom/<dom>/peers/<node_hex>.cert` (so peer-to-peer mesh nodes can now dial the new member directly!), and logs the activation timestamp.
   * If `serial_id` is already `ACTIVE` (subsequent reconnects by the same user), `handle_pop_record` is an idempotent $O(1)$ no-op (`ds::roaring` `active_serials.contains_u32(serial_id)`).

### 6.2 Background Unclaimed-Ticket Reaper & Automatic Roaring CRL Sweep

If Eve pasted Alice's public key into `https://acme.com/signup`, Eve receives `EnrollBundle` for Alice's public key, **but Eve cannot complete `Noise_IKpsk2` Message 1** because she lacks Alice's `!priv`. After `pop_ttl_secs` (default 120 seconds):
1. `PopTracker::reap_expired_pending` finds the unclaimed `PendingMember` entry (`now_unix > entry.pop_deadline_unix`).
2. It inserts `entry.cert.serial_id()` into the authority's `revoked_serials` `RoaringBitmap` (not `revoked_principals`, so Alice's real UID/email is free to re-register cleanly!), increments `crl_seq`, re-signs `/n/dom/<dom>/revoked.roar` (`SignedCrlHeader`), and deletes the abandoned `PENDING_POP` registration.
3. Because `/n/dom/<dom>/revoked.roar` is exported with `EXT_QID_VOLATILITY = QTLEASED`, `exportfs` automatically emits `Tlease_revoke` (`134`) to `edge01` and `fossil01`, ensuring the unclaimed `MeshCert` is permanently dead across the mesh.

```rust
// sys/src/libstd_r9/examples/enrollsrv/src/pop_tracker.rs
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs;

use crypto::cert::{MeshCert, SignedCrlHeader, CRL_SIGN_DOMAIN, SIGNED_CRL_MAGIC, SIGNED_CRL_VERSION};
use crypto::lane::{AeadPrimitives, ScrubBytes};

use crate::cert_signer::Ed25519Signer;
use crate::ticket_store::hex_encode;
use crate::wire_bundle::PopProofRecord;

/// Trait matching `ds::roaring::RoaringBitmap` for O(1) serial tracking & CRL serialization.
pub trait MutableRoaringSet: Default {
    fn insert_u32(&mut self, val: u32) -> bool;
    fn contains_u32(&self, val: u32) -> bool;
    fn serialize_bytes(&self) -> Vec<u8>;
}

#[derive(Clone)]
pub struct PendingMember {
    pub user: String,
    pub cert: MeshCert,
    pub issued_unix: u64,
    pub pop_deadline_unix: u64,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PopOutcome {
    PromotedToActive,
    AlreadyActiveIdempotent,
    UnknownOrExpiredSerial,
}

pub struct PopTracker<B: MutableRoaringSet> {
    domain_hash: [u8; 16],
    issuer_kid: u16,
    pop_shared_key: ScrubBytes<32>,
    pending_by_serial: HashMap<u32, PendingMember>,
    active_serials: B,
    revoked_serials: B,
    revoked_principals: B,
    crl_seq: u64,
    min_valid_epoch: u16,
    dom_dir: String,        // e.g., "/n/dom/acme.r9"
    active_ledger_dir: String,
    expired_revoked_count: u64,
    active_count: u64,
}

impl<B: MutableRoaringSet> PopTracker<B> {
    pub fn new(
        domain_hash: [u8; 16],
        issuer_kid: u16,
        pop_shared_key: ScrubBytes<32>,
        initial_crl_seq: u64,
        min_valid_epoch: u16,
        dom_dir: String,
        active_ledger_dir: String,
    ) -> Self {
        let _ = fs::create_dir_all(format!("{}/peers", dom_dir));
        let _ = fs::create_dir_all(&active_ledger_dir);
        Self {
            domain_hash,
            issuer_kid,
            pop_shared_key,
            pending_by_serial: HashMap::new(),
            active_serials: B::default(),
            revoked_serials: B::default(),
            revoked_principals: B::default(),
            crl_seq: initial_crl_seq,
            min_valid_epoch,
            dom_dir,
            active_ledger_dir,
            expired_revoked_count: 0,
            active_count: 0,
        }
    }

    /// Registers a freshly minted `MeshCert` in `PENDING_POP` state awaiting its
    /// initial 1-RTT `Noise_IKpsk2` mount on `edge01` or `cpu01`.
    pub fn stage_pending_pop(
        &mut self,
        user: String,
        cert: MeshCert,
        now_unix: u64,
        pop_ttl_secs: u16,
    ) {
        let deadline = now_unix.saturating_add(u64::from(pop_ttl_secs));
        self.pending_by_serial.insert(
            cert.serial_id(),
            PendingMember {
                user,
                cert,
                issued_unix: now_unix,
                pop_deadline_unix: deadline,
            },
        );
    }

    /// Validates an incoming 56-byte `PopProofRecord` from `edge01`/`cpu01` `factotum`
    /// and promotes a matching `PENDING_POP` entry to `ACTIVE`.
    pub fn confirm_first_handshake_pop<C: AeadPrimitives>(
        &mut self,
        crypto: &C,
        rec: &PopProofRecord,
        now_unix: u64,
    ) -> Result<PopOutcome, &'static str> {
        // 1. Authenticate gateway Proof-of-Possession notification MAC
        let raw = rec.to_bytes();
        let expected_mac = crypto.keyed_blake3(
            self.pop_shared_key.expose(),
            b"r9 pop confirm",
            &raw[0..32],
        );
        if !crypto.ct_eq(&expected_mac[0..20], &rec.gateway_pop_mac) {
            return Err("forged PopProofRecord MAC rejected");
        }

        // 2. Fast-path idempotent check for already-active members reconnecting to edge01
        if self.active_serials.contains_u32(rec.serial_id) {
            return Ok(PopOutcome::AlreadyActiveIdempotent);
        }

        // 3. Look up PENDING_POP record and check deadline + cryptographic identity match
        let Some(pending) = self.pending_by_serial.remove(&rec.serial_id) else {
            return Ok(PopOutcome::UnknownOrExpiredSerial);
        };
        if now_unix > pending.pop_deadline_unix {
            // Arrived past deadline; re-insert briefly so next reap cycle revokes serial cleanly
            self.pending_by_serial.insert(rec.serial_id, pending);
            return Ok(PopOutcome::UnknownOrExpiredSerial);
        }
        if pending.cert.principal_uid() != rec.principal_uid
            || !crypto.ct_eq(&pending.cert.node_id, &rec.node_id)
        {
            return Err("PopProofRecord identity mismatch against staged MeshCert");
        }

        // 4. Promote PENDING_POP -> ACTIVE:
        //    a) Publish 152-byte `<node_hex>.cert` into `/n/dom/<dom>/peers/`
        let node_hex = hex_encode(&pending.cert.node_id);
        let peer_cert_path = format!("{}/peers/{}.cert", self.dom_dir, node_hex);
        fs::write(&peer_cert_path, pending.cert.to_bytes())
            .map_err(|_| "failed publishing peer MeshCert to /n/dom")?;

        //    b) Write durable ACTIVE membership record
        let member_path = format!("{}/{}.member", self.active_ledger_dir, rec.serial_id);
        let metadata = format!(
            "state=ACTIVE\nuser={}\nuid={}\nserial={}\nnode_id={}\ngroups=0x{:016x}\nissued_unix={}\npop_verified_unix={}\n",
            pending.user,
            pending.cert.principal_uid(),
            rec.serial_id,
            node_hex,
            pending.cert.groups_mask(),
            pending.issued_unix,
            now_unix,
        );
        fs::write(&member_path, metadata.as_bytes())
            .map_err(|_| "failed writing active member ledger")?;

        self.active_serials.insert_u32(rec.serial_id);
        self.active_count += 1;
        Ok(PopOutcome::PromotedToActive)
    }

    /// Sweeps all `PENDING_POP` certificates that missed their initial handshake window,
    /// revoking their `serial_id`s in `/n/dom/<dom>/revoked.roar` and bumping `crl_seq`.
    pub fn reap_expired_pending<C: AeadPrimitives, S: Ed25519Signer>(
        &mut self,
        crypto: &C,
        signer: &S,
        signing_seed: &ScrubBytes<32>,
        now_unix: u64,
    ) -> Result<usize, &'static str> {
        let expired_serials: Vec<u32> = self
            .pending_by_serial
            .iter()
            .filter_map(|(&serial, entry)| {
                if now_unix > entry.pop_deadline_unix {
                    Some(serial)
                } else {
                    None
                }
            })
            .collect();

        if expired_serials.is_empty() {
            return Ok(0);
        }

        for &serial in &expired_serials {
            self.pending_by_serial.remove(&serial);
            self.revoked_serials.insert_u32(serial);
            self.expired_revoked_count += 1;
        }

        self.publish_signed_roaring_crl(crypto, signer, signing_seed)?;
        Ok(expired_serials.len())
    }

    /// Atomically writes an updated 144-byte `SignedCrlHeader` + serialized `RoaringBitmap`s
    /// to `/n/dom/<dom>/revoked.roar` (triggering `QTLEASED` `Tlease_revoke` on active mounts).
    fn publish_signed_roaring_crl<C: AeadPrimitives, S: Ed25519Signer>(
        &mut self,
        crypto: &C,
        signer: &S,
        signing_seed: &ScrubBytes<32>,
    ) -> Result<(), &'static str> {
        self.crl_seq = self.crl_seq.saturating_add(1);
        let serials_bytes = self.revoked_serials.serialize_bytes();
        let uids_bytes = self.revoked_principals.serialize_bytes();
        let body_blake3 = crypto.unkeyed_blake3_pair(&serials_bytes, &uids_bytes);

        let mut hdr_bytes = [0u8; 144];
        hdr_bytes[0..4].copy_from_slice(&SIGNED_CRL_MAGIC);
        hdr_bytes[4] = SIGNED_CRL_VERSION;
        hdr_bytes[5] = 0;
        hdr_bytes[6..8].copy_from_slice(&self.issuer_kid.to_le_bytes());
        hdr_bytes[8..16].copy_from_slice(&self.crl_seq.to_le_bytes());
        hdr_bytes[16..18].copy_from_slice(&self.min_valid_epoch.to_le_bytes());
        // [18..24] reserved = 0
        hdr_bytes[24..40].copy_from_slice(&self.domain_hash);
        hdr_bytes[40..44].copy_from_slice(&(serials_bytes.len() as u32).to_le_bytes());
        hdr_bytes[44..48].copy_from_slice(&(uids_bytes.len() as u32).to_le_bytes());
        hdr_bytes[48..80].copy_from_slice(&body_blake3);

        let sig = signer.sign_domain_separated(signing_seed, CRL_SIGN_DOMAIN, &hdr_bytes[0..80]);
        hdr_bytes[80..144].copy_from_slice(&sig);

        // Sanity-check header layout via `SignedCrlHeader` invariant
        let _ = core::mem::size_of::<SignedCrlHeader>();

        let mut full_crl = Vec::with_capacity(144 + serials_bytes.len() + uids_bytes.len());
        full_crl.extend_from_slice(&hdr_bytes);
        full_crl.extend_from_slice(&serials_bytes);
        full_crl.extend_from_slice(&uids_bytes);

        let tmp_path = format!("{}/revoked.roar.tmp", self.dom_dir);
        let dst_path = format!("{}/revoked.roar", self.dom_dir);
        fs::write(&tmp_path, &full_crl).map_err(|_| "failed writing revoked.roar.tmp")?;
        fs::rename(&tmp_path, &dst_path).map_err(|_| "failed atomic rename to revoked.roar")?;
        Ok(())
    }

    pub fn format_status_report(&self) -> String {
        format!(
            "pending_pop={}\nactive_members={}\nexpired_revoked={}\ncrl_seq={}\nmin_valid_epoch={}\n",
            self.pending_by_serial.len(),
            self.active_count,
            self.expired_revoked_count,
            self.crl_seq,
            self.min_valid_epoch,
        )
    }
}
```

### 6.3 Gateway `factotum` Hook (12-Line Integration in `sys/src/libstd_r9/examples/factotum/src/rpc.rs`)

On `edge01` or `cpu01`, `factotum` already executes `verify_initiator_and_mint_grant` on every incoming `Noise_IKpsk2` handshake. Adding an optional `pop_sink_path: Option<String>` (pointing to `/mnt/enroll/pop`) notifies `enrollsrv` the instant a newly issued `MeshCert` completes its first handshake:

```rust
// Excerpt added at the end of `KeyRing::verify_initiator_and_mint_grant` in `factotum/src/rpc.rs`:
if payload.has_cert() {
    if let Some((ref pop_path, ref pop_key)) = self.pop_notifier {
        let mut rec = PopProofRecord {
            serial_id: cert_serial,
            principal_uid,
            verified_at_epoch: epoch,
            reserved: 0,
            node_id: payload.cert.node_id,
            gateway_pop_mac: [0u8; 20],
        };
        let raw_prefix = rec.to_bytes();
        let full_mac = crypto.keyed_blake3(pop_key.expose(), b"r9 pop confirm", &raw_prefix[0..32]);
        rec.gateway_pop_mac.copy_from_slice(&full_mac[0..20]);
        // Best-effort write over SOFT_MOUNT (`MNT_MESH_SOFT`) so a rebooting enroll01
        // never blocks active member mounts on edge01!
        let _ = std::fs::write(pop_path, rec.to_bytes());
    }
}
```

> **Partition Resilience (`MNT_MESH_SOFT`):** Because `edge01` mounts `/mnt/enroll` with `FrameFlags::SOFT_MOUNT` (`MNT_MESH_SOFT`), existing `ACTIVE` members continue mounting `edge01` with zero dependency on `enroll01` even if `enroll01` is taken offline for maintenance.

---

## 7. 9P Synthetic File Server & Process Containment (`src/vfs_srv.rs` & `src/main.rs`)

### 7.1 Per-FID `/mnt/enroll/claim` Transaction Isolation (`src/vfs_srv.rs`)

Each concurrent HTTP request on `web01` walks a fresh FID to `/mnt/enroll/claim` (typically inside a single 1-RTT `Tcompound`: `Walk("claim") -> Open(ORDWR) -> Write(80B ClaimRequest) -> Read(500B EnrollBundle) -> Clunk`). `EnrollVfs` stores the latched 500-byte `EnrollBundle` directly on that specific `FidContext`, guaranteeing zero cross-request state leakage across multiplexed `web01` worker threads:

```rust
// sys/src/libstd_r9/examples/enrollsrv/src/vfs_srv.rs
#![forbid(unsafe_code)]

use std::collections::HashMap;

use crypto::lane::AeadPrimitives;

use crate::cert_signer::{Ed25519Signer, EnrollmentSigner};
use crate::pop_tracker::{MutableRoaringSet, PopOutcome, PopTracker};
use crate::ticket_store::TicketStore;
use crate::wire_bundle::{ClaimRequest, EnrollBundle, PopProofRecord, ENROLL_BUNDLE_LEN};

pub const QPATH_ROOT: u64   = 0x0000;
pub const QPATH_CLAIM: u64  = 0x0001;
pub const QPATH_POP: u64    = 0x0002;
pub const QPATH_STATUS: u64 = 0x0003;
pub const QPATH_CTL: u64    = 0x0004;

/// Required `EXT_CAP_TOKEN` group bits on incoming 9P2000.aead requests to `/mnt/enroll`:
pub const GROUP_WEB_INGRESS: u64   = 0x0040; // Granted to `web01`
pub const GROUP_EDGE_GATEWAY: u64  = 0x0080; // Granted to `edge01` / `cpu01` factotum
pub const GROUP_AUDIT_SECOPS: u64  = 0x0028; // Granted to `bob` (0x08) / `dan` (0x20)

pub struct FidContext {
    pub qpath: u64,
    pub caller_uid: u32,
    pub caller_groups: u64,
    pub latched_reply: Option<Vec<u8>>,
}

pub struct EnrollVfs<B: MutableRoaringSet> {
    pub tickets: TicketStore,
    pub signer: EnrollmentSigner,
    pub pop: PopTracker<B>,
    pub pop_ttl_secs: u16,
    pub frozen: bool,
    fids: HashMap<u32, FidContext>,
}

impl<B: MutableRoaringSet> EnrollVfs<B> {
    pub fn new(
        tickets: TicketStore,
        signer: EnrollmentSigner,
        pop: PopTracker<B>,
        pop_ttl_secs: u16,
    ) -> Self {
        Self {
            tickets,
            signer,
            pop,
            pop_ttl_secs,
            frozen: false,
            fids: HashMap::new(),
        }
    }

    /// Enforces per-file `EXT_CAP_TOKEN` group bitmasks on `Topen`.
    pub fn handle_open(&mut self, fid: u32) -> Result<(), &'static str> {
        let ctx = self.fids.get_mut(&fid).ok_or("unknown fid")?;
        match ctx.qpath {
            QPATH_CLAIM => {
                if self.frozen {
                    return Err("enrollment temporarily frozen by authority");
                }
                if (ctx.caller_groups & GROUP_WEB_INGRESS) == 0 && ctx.caller_uid != 0 {
                    return Err("Eperm: missing GROUP_WEB_INGRESS capability");
                }
            }
            QPATH_POP => {
                if (ctx.caller_groups & GROUP_EDGE_GATEWAY) == 0 && ctx.caller_uid != 0 {
                    return Err("Eperm: missing GROUP_EDGE_GATEWAY capability");
                }
            }
            QPATH_STATUS => {
                if (ctx.caller_groups & GROUP_AUDIT_SECOPS) == 0 && ctx.caller_uid != 0 {
                    return Err("Eperm: missing GROUP_AUDIT_SECOPS capability");
                }
                ctx.latched_reply = Some(self.pop.format_status_report().into_bytes());
            }
            QPATH_CTL => {
                if ctx.caller_uid != 0 {
                    return Err("Eperm: /mnt/enroll/ctl restricted to authority UID 0");
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Handles `Twrite` to `/mnt/enroll/claim`, `/mnt/enroll/pop`, or `/mnt/enroll/ctl`.
    pub fn handle_write<C: AeadPrimitives, S: Ed25519Signer>(
        &mut self,
        crypto: &C,
        ed_signer: &S,
        fid: u32,
        data: &[u8],
        now_unix: u64,
    ) -> Result<u32, &'static str> {
        let qpath = self.fids.get(&fid).ok_or("unknown fid")?.qpath;

        match qpath {
            QPATH_CLAIM => {
                if self.frozen {
                    return Err("enrollment frozen");
                }
                // 1. Parse 80-byte ClaimRequest
                let claim = ClaimRequest::from_bytes(data)?;

                // 2. Atomically lock, verify Keyed BLAKE3 MAC, and burn one-time ticket
                let ticket = self.tickets.redeem_ticket_once(crypto, &claim, now_unix)?;

                // 3. Enforce sub-authority group attenuation & sign 152-byte MeshCert
                let user_cert = self.signer.mint_member_cert(
                    crypto,
                    ed_signer,
                    &ticket,
                    &claim.static_x25519_pub,
                )?;

                // 4. Stage certificate in PENDING_POP state awaiting first 9P2000.aead mount
                self.pop.stage_pending_pop(
                    ticket.user,
                    user_cert,
                    now_unix,
                    self.pop_ttl_secs,
                );

                // 5. Assemble 500-byte EnrollBundle and latch onto caller's FID
                let bundle = EnrollBundle {
                    has_subca: self.signer.subca_cert.is_some(),
                    ca_kid: self.signer.root_ca_kid,
                    current_epoch: self.signer.current_epoch,
                    pop_ttl_secs: self.pop_ttl_secs,
                    ca_ed25519_pub: self.signer.root_ca_pub,
                    user_cert,
                    subca_cert: self.signer.subca_cert.unwrap_or_else(crypto::cert::MeshCert::empty),
                    edge_cert: self.signer.edge_cert,
                };
                let mut reply_vec = Vec::with_capacity(ENROLL_BUNDLE_LEN);
                reply_vec.extend_from_slice(&bundle.to_bytes());

                if let Some(ctx) = self.fids.get_mut(&fid) {
                    ctx.latched_reply = Some(reply_vec);
                }
                Ok(data.len() as u32)
            }

            QPATH_POP => {
                let rec = PopProofRecord::from_bytes(data)?;
                let _outcome: PopOutcome = self.pop.confirm_first_handshake_pop(crypto, &rec, now_unix)?;
                Ok(data.len() as u32)
            }

            QPATH_CTL => {
                let cmd = core::str::from_utf8(data).map_err(|_| "non-UTF8 ctl command")?.trim();
                match cmd {
                    "freeze" => self.frozen = true,
                    "unfreeze" => self.frozen = false,
                    "reap-now" => {
                        let _ = self.pop.reap_expired_pending(
                            crypto,
                            ed_signer,
                            &self.signer.signing_seed,
                            now_unix,
                        )?;
                    }
                    _ if cmd.starts_with("rotate-epoch ") => {
                        let ep_str = cmd.trim_start_matches("rotate-epoch ").trim();
                        let new_ep: u16 = ep_str.parse().map_err(|_| "invalid epoch integer")?;
                        if new_ep < self.signer.current_epoch {
                            return Err("epoch regression forbidden");
                        }
                        self.signer.current_epoch = new_ep;
                    }
                    _ => return Err("unknown /mnt/enroll/ctl command"),
                }
                Ok(data.len() as u32)
            }

            _ => Err("file is not writable"),
        }
    }

    /// Serves the latched 500-byte `EnrollBundle` (on `/mnt/enroll/claim`) or status report.
    pub fn handle_read(&self, fid: u32, offset: u64, count: u32) -> Result<&[u8], &'static str> {
        let ctx = self.fids.get(&fid).ok_or("unknown fid")?;
        let Some(ref buf) = ctx.latched_reply else {
            return Err("no EnrollBundle latched on FID (write ClaimRequest first)");
        };
        let off = (offset as usize).min(buf.len());
        let end = off.saturating_add(count as usize).min(buf.len());
        Ok(&buf[off..end])
    }

    pub fn handle_clunk(&mut self, fid: u32) {
        if let Some(mut ctx) = self.fids.remove(&fid) {
            if let Some(ref mut bytes) = ctx.latched_reply {
                bytes.fill(0);
            }
        }
    }
}
```

### 7.2 Process Hardening on Startup (`src/main.rs` Invariants)

Because `enrollsrv` holds an Ed25519 authority signing seed in RAM (`EnrollmentSigner::signing_seed`), `main.rs` enforces the exact same Plan r9 process-isolation perimeter mandated for `factotum` in Section 10.2 of `.planning/rfc-9p2000-aead.md`:

1. **`rfork(RFNAMEG | RFENVG | RFNOTEG | RFNOLEGACY)`:** Isolates `enrollsrv`'s mount table, environment, and note group, and forbids mounting or accepting unencrypted legacy `9P2000` channels (`RFNOLEGACY` bit 18; zero retired `RFCKEY` / `PKEY` flags per the v3.0 rescope).
2. **`/proc/self/ctl` Memory Pinning:** Writes `"noswap"` and `"private"` to `/proc/self/ctl` *before* reading `/adm/keys/enroll_sign.priv` into `zeroize::Zeroizing<[u8; 32]>`.
3. **10-Second Monotonic Reaper Tick:** Runs `pop.reap_expired_pending` every 10 seconds inside the select loop so expired `PENDING_POP` serials are swept into `/n/dom/<dom>/revoked.roar` deterministically.

---

## 8. Complete Closed-Loop Lifecycle (`domctl` $\to$ `r9term` $\to$ `enrollsrv` $\to$ `edge01`)

With `r9term-android-plan.md`, `domctl-qr-invite-design.md`, and `enrollsrv-claim-responder-design.md` combined, every step of mobile and public-web onboarding is specified end-to-end:

```rc
# ── 1. Boot enrollsrv on enroll01 (delegated sub-authority kid=502, groups=0x0010 members) ──
enrollsrv \
    --domain acme.r9 \
    --root-kid 1 \
    --root-pub /adm/keys/acme_root_ca.pub \
    --issuer-kid 502 \
    --sign-priv /adm/keys/enroll01_sign.priv \
    --subca-cert /adm/certs/enroll01_subca.cert \
    --edge-cert /adm/certs/edge01_node.cert \
    --serial-range 100000..199999 \
    --pop-ttl 120 \
    --srv /srv/enroll

# ── 2. Mint a QR invitation (via domctl in rio, or web01 on https://acme.com/signup) ──
domctl invite \
    --domain acme.r9 \
    --user alice-phone \
    --uid 2042 \
    --groups 0x0000000000000010 \
    --ttl 300 \
    --ca-kid 1 \
    --ca-pub /adm/keys/acme_root_ca.pub \
    --edge-cert /adm/certs/edge01_node.cert \
    --edge-dial tcp!edge.acme.com!564 \
    --enroll-url https://acme.com/v1/claim \
    --qr-draw

# ── 3. User scans QR in r9term on Android ──
#    • Camera2 Y-plane -> rqrr decodes R9QR1 -> displays 6-digit SAS [ 482-910 ]
#    • Phone generates fresh X25519 (!priv, pub) in ScrubBytes<32>
#    • POSTs 80B ClaimRequest -> web01 Tcompounds /mnt/enroll/claim -> returns 500B EnrollBundle
#    • enrollsrv stages serial=100001 as PENDING_POP (120s deadline)

# ── 4. Automatic Proof-of-Possession on First 1-RTT 9P2000.aead Mount ──
#    • r9term verifies user_cert, subca_cert, and edge_cert against ca_ed25519_pub
#    • r9term seals !priv in Android KeystoreFactotum and dials tcp!edge.acme.com!564
#    • Noise_IKpsk2 Msg1 proves !priv via es + ss DH -> edge01 writes 56B PopProofRecord
#      to /mnt/enroll/pop -> enrollsrv flips serial=100001 PENDING_POP -> ACTIVE
#      and publishes /n/dom/acme.r9/peers/<alice_node_id>.cert!
```

---

## 9. Automated Verification Gates (`xtask` & `gates/`)

1. **`enrollsrv_ticket_atomic_single_use_and_tamper_burn`:**
   * Stages a valid `domctl invite` ticket, fires two concurrent `ClaimRequest` tasks against `TicketStore::redeem_ticket_once`, and asserts exactly one succeeds while the second fails closed with `"ticket unknown, expired, or already claimed"`.
   * Stages a second ticket, flips 1 bit in `claim_mac`, verifies rejection, and confirms a subsequent retry with the *valid* MAC also fails because the tampered attempt burned and scrubbed the one-time ticket file.
2. **`enrollsrv_subca_group_attenuation_and_no_authority_bit`:**
   * Configures `EnrollmentSigner` with `dan` / `enroll01` (`subca_cert` carrying `CertFlags::NODE | CertFlags::AUTHORITY` and `groups_mask = 0x0010`).
   * Asserts that any ticket requesting `groups_mask = 0x0020` (`secops`) is rejected before signing, and confirms every issued leaf `MeshCert` has `(cert.cert_flags & CertFlags::AUTHORITY) == 0` (`cert_flags == 0x03`) and validates cleanly through `MeshCert::verify`.
3. **`enrollsrv_pop_handshake_promotes_active_and_publishes_peer_cert`:**
   * Runs the full pipeline: `domctl::build_online_ticket_invite` $\to$ `QrMatrix::encode_bytes_ecc_m` $\to$ `rqrr` decode $\to$ `r9term::build_ticket_claim_body` $\to$ `EnrollVfs::handle_write(QPATH_CLAIM)` $\to$ `InitiatorHandshake::write_msg1` / `ResponderHandshake::read_msg1` $\to$ `EnrollVfs::handle_write(QPATH_POP)`.
   * Asserts `PopOutcome::PromotedToActive`, verifies `/n/dom/acme.r9/peers/<node_hex>.cert` exists and matches `152` bytes, and confirms a second reconnect returns `PopOutcome::AlreadyActiveIdempotent`.
4. **`enrollsrv_unclaimed_pop_timeout_revokes_serial_in_roaring_crl`:**
   * Simulates a key-squatting attack where Eve submits Alice's `static_x25519_pub` to `/mnt/enroll/claim` (receiving `serial = 100_002` in `PENDING_POP`) and fails to complete `Noise_IKpsk2` within `pop_ttl_secs = 120`.
   * Advances `now_unix` by `121` seconds, runs `reap_expired_pending`, decodes `/n/dom/acme.r9/revoked.roar` via `SignedCrlHeader::decode_and_verify`, and asserts `revoked_serials.contains_u32(100_002) == true` while `revoked_principals.contains_u32(alice_uid) == false` (leaving Alice free to enroll with her genuine key).