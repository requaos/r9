# Plan r9 Mobile `Noise_IKpsk2` & `r9cpu` Reverse-Mount Session Bootstrap (`r9term-proto/src/handshake.rs`)

**Document Path:** `docs/r9term-handshake-r9cpu-design.md`  
**Target Subsystems:**  
* `tools/r9term/crates/r9term-proto/src/handshake.rs` (`#![no_std]`, `#![forbid(unsafe_code)]` `R9CpuBootstrapDriver` & `ReverseTermSession`)  
* `sys/src/libstd_r9/examples/cpusrv/` (Companion `r9` CPU session spawner exporting `/mnt/cpu/{clone,<n>/ctl,<n>/term}`, `docs/cpusrv-r9cpu-daemon-design.md`)  
**Wire Counterparts:**  
* `port/src/devmnt.rs` (`ClientBootstrapDriver`) & `port/src/chan/transport.rs` (multi-lane `Session` + `AFID_REKEY = 0xFFFF_FFFD` / `FID_CURRENT = 0xFFFF_FFFE`)  
* `port/src/exportfs.rs` (`ServerBootstrapDriver`, `ExportSession`)  
* `crypto/src/noise_ik.rs` (`InitiatorHandshake`, `MSG1_LEN = 296`, `MSG2_LEN = 112`, `ClientAuthPayload`, `CapGrant`)  
* `crypto/src/cert.rs` (`MeshCert`, `RoaringCrl`; `verify_chain` & `InlineAuthorityDir` per `docs/cert-verify-chain-design.md`)  
**Safety Contract:** `#![no_std]` (with `alloc` only for dynamic strings where needed, zero heap allocation in the core wire state machine), `#![forbid(unsafe_code)]`, deterministic `zeroize::Zeroizing` scrubbing of all transient Diffie-Hellman scalars and session secrets, and strict nonce/direction separation across forward setup and reverse `/mnt/term` export.

> **Codebase Alignment Note (2026-12-11):** In the listings below, `ScrubBytes<32>` maps to `zeroize::Zeroizing<[u8; 32]>`, `AeadPrimitives` maps to `crypto::{cert, noise_ik, lane, mac}`, and `MeshSessionMux` maps to `port::chan::transport::Session`. `Rversion` carries the D-05 optional trailing `epoch[2]` (absent = epoch `0`) absorbed whole into `H_0`.

---

## 1. Architectural Problem & The `r9cpu` Role-Inversion Protocol

In classic Plan 9 `drawterm` / 9front `rcpu`, connecting a mobile or desktop terminal to a remote CPU server (`cpu01`) works by authenticating over a raw TCP socket, transmitting a cleartext or TLS-wrapped `rc` shell preamble, and then abruptly flipping the raw socket so the remote CPU kernel calls `mount(net_fd, "/mnt/term")` while `drawterm` starts serving plain `9P2000`.

In **Plan r9**, we want the exact same **single-connection NAT/firewall traversal** (critical on cellular LTE/5G where `cpu01` cannot dial back inbound to an Android phone behind carrier-grade NAT) **without** abandoning `9P2000.aead`'s multi-lane encryption, anti-splicing transcript binding, or `1 << 48` in-band re-keying:

### Why Naive Socket Role-Flipping Is Unsafe Under AEAD (and How `r9cpu` Solves It)
If a client simply finishes `ClientBootstrapDriver` (`Tversion` $\to$ `Rattach`) and starts answering `Tversion` from `cpu01`'s `devmnt` on the same `MeshSessionMux` keys without careful directional key discipline:
1. **Nonce & Direction Collision Hazard:** During Phase 1 (Forward Setup), `r9term` transmits with `Direction::ClientToServer` (`gen = 0, seq = 0, 1, ...`) and receives with `Direction::ServerToClient`. Once roles invert in Phase 3 (where `cpu01`'s kernel `devmnt` becomes the **9P Client** sending `Tattach`/`Twalk`/`Topen`/`Tread` to `/mnt/term` and `r9term` becomes the **9P Responder** sending `Rattach`/`Rwalk`/`Rread`), **directional ChaCha20/BLAKE3 keys must NEVER swap or reset their sequence counters to zero under the same PRK!**
2. **Double-Handshake Waste Over Mobile Links:** Running a second plain `Tversion` + `Noise_IKpsk2` handshake in reverse after flipping the stream would burn 3 extra cellular RTTs (150–250 ms) when both peers have *already* mutually verified each other's `MeshCert`s and derived forward-secret `S_session` + `H_0`.

### The 3-Phase `r9cpu` Cryptographic Role-Inversion Design (2.5 RTT Total)

`r9term-proto/src/handshake.rs` achieves full mutual authentication, remote `rfork(RFNAMEG | RFPROC | RFNOLEGACY)` namespace spawning, and reverse `/mnt/term` `9P2000.aead` mounting in **2.5 RTTs total** over a single outbound TCP or UDP mesh flow:

```text
r9term (Android Initiator)                                  cpu01 (`exportfs` + `cpusrv`)
==========================                                  =============================
  [Offline Pre-Check]
  Verify `edge_cert` (`CertFlags::NODE`) via
  `MeshCert::verify_chain` + `InlineAuthorityDir`
  Extract verified `remote_static_pub` (32 B)

  ── Phase 1: Standard 9P2000.aead Bootstrap (port/src/exportfs.rs Parity) ──────────
  1. Plain Tversion(msize=65536, "9P2000.aead")  ─────────►
                                                 ◄─────────  Plain Rversion(65536, "9P2000.aead")
  2. Plain Tauth(afid=1, uname, "/mnt/cpu")      ─────────►  (Pipelined or sequential; hashed into H_0)
                                                 ◄─────────  Plain Rauth(aqid)
  3. Plain Twrite(afid=1, Msg1 [296 B])          ─────────►  factotum verifies user MeshCert chain + CRL,
     (e_c || Enc(s_c) || Enc(ClientAuthPayload))             emits 56B PopProofRecord -> /mnt/enroll/pop!
                                                 ◄─────────  Plain Rwrite(296)
  4. Plain Tread(afid=1, count=112)              ─────────►
                                                 ◄─────────  Plain Rread(Msg2 [112 B]: e_s || Enc(CapGrant))

  [Both peers finalize `H_0` & derive `MeshSessionMux` Gen 0]
    • r9term TX = ClientToServer (gen=0)   |   cpu01 RX = ClientToServer (gen=0)
    • r9term RX = ServerToClient (gen=0)   |   cpu01 TX = ServerToClient (gen=0)

  ── Phase 2: 1-RTT Sealed `Tattach` + `Tcompound` CPU Session Allocation ───────────
  5. Sealed Tattach(fid=2, aname="/mnt/cpu")     ─────────►  Attaches `cpusrv` synthetic tree w/ EXT_CAP_TOKEN
                                                 ◄─────────  Sealed Rattach(qid, root_handle)
  6. Sealed Tcompound (opcode 130) on `root_handle`:
       [0] Walk("clone") -> FID_CURRENT
       [1] Open(ORDWR)
       [2] Write("reverse-aead msize=65536 cmd=rio\n")
       [3] Read(count=64)                        ─────────►  `cpusrv` allocates session `<sid>`, forks
                                                 ◄─────────  Sealed Rcompound:
                                                             `"OK R9CPU1 sid=7 epoch=4 term_cap=<hex>\n"`

  ── Phase 3: Generation-1 Cutover Into Reverse `/mnt/term` 9P2000.aead Responder ───
     Derive `H_rev = BLAKE3("r9cpu reverse cutover" || H_0 || sid_le || epoch_le)`
     Advance `MeshSessionMux` to `gen = 1` using `(H_rev, S_role_flip)`:
       • r9term TX stays `Direction::ClientToServer` (gen=1, seq=0..) -> carries R-messages!
       • r9term RX stays `Direction::ServerToClient` (gen=1, seq=0..) -> carries T-messages!
                                                 ◄─────────  `cpu01` kernel `devmnt` sends sealed
                                                             `Tattach(aname="/mnt/term")` on Gen 1!
  7. Sealed `Rattach(root_qid, term_root_handle)` ────────►  `cpurc` runs:
                                                             `bind -b /mnt/term/dev /dev`
                                                             `bind -c /mnt/term/android /n/android`
                                                             `exec rio`
```

### Key Cryptographic Invariants of the Generation-1 Role Cutover
1. **Strict Physical-Endpoint Direction Pinning:** Even after `r9term` switches from sending `T-messages` to sending `R-messages`, `r9term`'s outbound transmitter **always** uses `Direction::ClientToServer` (the physical connection initiator) and `cpu01`'s outbound transmitter **always** uses `Direction::ServerToClient` (the physical connection responder). Thus no `(key, nonce)` pair can ever collide across directions.
2. **Domain-Separated Generation-1 Key Roll (`S_role_flip` + `H_rev`):** Rather than continuing on Generation 0 sequence numbers after `cpusrv` hands the underlying channel descriptor to `cpu01`'s `devmnt`, both endpoints derive a fresh forward-secret sub-secret:
   $$S_{\text{role\_flip}} = \text{Keyed\_BLAKE3}\big(\text{key} = S_{\text{session}},\ \text{ctx} = \text{"r9cpu role flip"},\ \text{msg} = H_0 \parallel \mathtt{session\_id\_le}\big)$$
   and initialize a clean Generation-1 `MeshSessionMux` (`tx_gen = 1, rx_gen = 1`). Old `S_session` and Generation-0 lane keys are scrubbed immediately via `ScrubBytes::scrub()`. Any delayed or replayed Phase-2 packet from Generation 0 fails `AeadHeader` MAC verification immediately!
3. **In-Band Re-Keying (`1 << 48`) Preserved:** In Phase 3, `cpu01`'s `devmnt` is the 9P Client of `/mnt/term`, so whenever `mux.needs_rekey()` triggers during a multi-day `rio`/`acme` mobile session, `r9term`'s `ReverseTermSession` runs the exact `ServerRekeyResponder` state machine (`AFID_REKEY = 0xFFFF_FFFD` on `MeshLane::Control`) matching `port/src/exportfs.rs`!

---

## 2. Complete `#![no_std]` Implementation (`r9term-proto/src/handshake.rs`)

Unlike kernel `port/src/devmnt.rs`—which delegates X25519 scalar math over a `#|` pipe to `/mnt/factotum/rpc`—`r9term` on Android links `crypto/` directly inside `libr9term_android.so` and receives its hardware-Keystore-unwrapped 32-byte `ScrubBytes<32>` private key for the duration of `R9CpuBootstrapDriver::new`. As soon as `Msg2` is processed and `S_role_flip` is derived, **both the static private key copy and the ephemeral X25519 secret are deterministically zeroized in RAM**, so long-term key material does not even remain in native heap memory while the multi-hour `rio` session runs!

```rust
// tools/r9term/crates/r9term-proto/src/handshake.rs
#![no_std]
#![forbid(unsafe_code)]

use crypto::cert::{
    hash_auth_domain, CertError, CertFlags, CrlChecker, Ed25519Verifier, InlineAuthorityDir,
    MeshCert,
};
use crypto::lane::{AeadPrimitives, Direction, LaneKeys, MeshLane, ReplayWindow, ScrubBytes};
use crypto::noise_ik::{
    CapGrant, ClientAuthPayload, Dh25519, InitiatorHandshake, NoiseError, AUTH_FLAG_HAS_CERT,
    MSG1_LEN, MSG2_LEN,
};

use crate::mux::{MeshSessionMux, RxLaneState, VerifiedHeader};
use crate::wire_aead::{
    FrameFlags, Opcode, StatefulHandle, WireError, AFID_REKEY, FID_CURRENT, NOTAG,
};
use crate::wire_tlv::TlvWriter;

pub const DIALECT_AEAD: &[u8] = b"9P2000.aead";
pub const R9CPU_ACK_PREFIX: &[u8] = b"OK R9CPU1 ";

const BOOTSTRAP_TAG: u16 = 1;
const COMPOUND_TAG: u16 = 2;
const BOOTSTRAP_AFID: u32 = 1;
const CPU_ROOT_FID: u32 = 2;
const CLONE_WORK_FID: u32 = 3;

const TREKEY_BODY_LEN: usize = 1 + 4 + 32;
const REKEY_KIND_MARKER: u8 = 1;
const REKEY_KIND_ACK: u8 = 2;

/// Streaming unkeyed BLAKE3 transcript state (identical contract to `port/src/devmnt.rs`).
pub trait TranscriptHasher {
    fn new() -> Self;
    fn update(&mut self, bytes: &[u8]);
    fn finalize(self) -> [u8; 32];
}

/// Minimal empty CRL used on very first WAN/QR contact prior to mounting `/n/dom/<dom>/revoked.roar`
/// (still enforces `min_valid_epoch` and certificate expiry window!).
pub struct BootstrapFloorCrl {
    pub min_epoch: u16,
}

impl CrlChecker for BootstrapFloorCrl {
    #[inline]
    fn min_valid_epoch(&self) -> u16 {
        self.min_epoch.max(1)
    }
    #[inline]
    fn is_serial_revoked(&self, _serial_id: u32) -> bool {
        false
    }
    #[inline]
    fn is_principal_revoked(&self, _principal_uid: u32) -> bool {
        false
    }
}

/// Complete credentials unpacked from `KeystoreFactotum` + QR `EnrollBundle` (`R9QR1` / `R9EB1`)
/// for dialing an `r9` CPU or edge gateway node.
pub struct TerminalDialCredentials {
    /// Target authentication domain (e.g., `"lab.r9"` or `"acme.r9"`).
    pub domain_buf: [u8; 64],
    pub domain_len: usize,
    /// Remote Plan r9 username (e.g., `"larry"` or `"alice"`).
    pub uname_buf: [u8; 32],
    pub uname_len: usize,
    /// Command to launch once `/mnt/term` is bound on `cpu01` (default: `"rio"`).
    pub remote_cmd_buf: [u8; 48],
    pub remote_cmd_len: usize,

    /// Hardware-Keystore-unwrapped per-domain X25519 private key (`!priv`), scrubbed immediately
    /// after `Noise_IKpsk2` Message 2 completes!
    pub local_static_priv: ScrubBytes<32>,
    /// Optional domain pre-shared key (`[0u8; 32]` when using pure `MeshCert` PKI mode).
    pub psk: ScrubBytes<32>,
    /// Fresh 32-byte CSPRNG ephemeral scalar + 8-byte `ClientAuthPayload::nonce_salt` entropy.
    pub ephemeral_secret: ScrubBytes<32>,
    pub nonce_salt: [u8; 8],

    /// User's signed 152-byte `MeshCert` (`CertFlags::NODE | CertFlags::USER = 0x03`).
    pub user_cert: MeshCert,
    /// Entry gateway / CPU server's signed 152-byte `MeshCert` (`CertFlags::NODE = 0x01`).
    pub edge_cert: MeshCert,
    /// Trust anchor directory (`root_ca_kid`, `root_ed25519_pub`, plus optional `enroll01` sub-CA).
    pub trust_dir: InlineAuthorityDir,
    pub observed_epoch: u16,
    pub requested_msize: u32,
    pub datagram_mesh: bool,
}

impl TerminalDialCredentials {
    #[inline]
    pub fn domain_str(&self) -> Result<&str, HandshakeError> {
        core::str::from_utf8(&self.domain_buf[..self.domain_len])
            .map_err(|_| HandshakeError::InvalidUtf8Config)
    }

    #[inline]
    pub fn uname_str(&self) -> Result<&str, HandshakeError> {
        core::str::from_utf8(&self.uname_buf[..self.uname_len])
            .map_err(|_| HandshakeError::InvalidUtf8Config)
    }

    #[inline]
    pub fn remote_cmd_str(&self) -> Result<&str, HandshakeError> {
        core::str::from_utf8(&self.remote_cmd_buf[..self.remote_cmd_len])
            .map_err(|_| HandshakeError::InvalidUtf8Config)
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum HandshakeError {
    InvalidUtf8Config,
    EdgeCertInvalid(CertError),
    UserCertInvalid(CertError),
    Noise(NoiseError),
    Wire(WireError),
    VersionDowngradeRejected,
    UnexpectedReplyOpcode(u8),
    ServerReturnedRerror,
    MalformedPlainFrame,
    MalformedR9CpuGrant,
    ReverseAttachCapMismatch,
}

impl From<NoiseError> for HandshakeError {
    fn from(e: NoiseError) -> Self {
        Self::Noise(e)
    }
}

impl From<WireError> for HandshakeError {
    fn from(e: WireError) -> Self {
        Self::Wire(e)
    }
}

enum CpuBootstrapPhase<H: TranscriptHasher> {
    /// Phase 1a: Emit plain `Tversion(msize, "9P2000.aead")`.
    SendTversion {
        hasher: H,
        noise: InitiatorHandshake,
        auth_payload: ClientAuthPayload,
    },
    RecvRversion {
        hasher: H,
        noise: InitiatorHandshake,
        auth_payload: ClientAuthPayload,
    },
    /// Phase 1b: Emit plain `Tauth(afid=1, uname, "/mnt/cpu")` & pre-compute 296B `Msg1`.
    SendTauth {
        hasher: H,
        noise: InitiatorHandshake,
        msg1: [u8; MSG1_LEN],
        negotiated_msize: u32,
    },
    RecvRauth {
        hasher: H,
        noise: InitiatorHandshake,
        msg1: [u8; MSG1_LEN],
        negotiated_msize: u32,
    },
    /// Phase 1c: Emit plain `Twrite(afid=1, offset=0, Msg1[296B])`.
    SendMsg1 {
        hasher: H,
        noise: InitiatorHandshake,
        msg1: [u8; MSG1_LEN],
        negotiated_msize: u32,
    },
    RecvRwriteMsg1 {
        hasher: H,
        noise: InitiatorHandshake,
        negotiated_msize: u32,
    },
    /// Phase 1d: Emit plain `Tread(afid=1, offset=0, count=112)`.
    SendTreadMsg2 {
        hasher: H,
        noise: InitiatorHandshake,
        negotiated_msize: u32,
    },
    RecvRreadMsg2 {
        hasher: H,
        noise: InitiatorHandshake,
        negotiated_msize: u32,
    },
    /// Phase 2a: Emit Gen-0 AEAD-sealed `Tattach(fid=2, aname="/mnt/cpu")` with `EXT_CAP_TOKEN`.
    SendSealedCpuAttach {
        mux: MeshSessionMux,
        s_session: ScrubBytes<32>,
        h0: [u8; 32],
        cap_grant: CapGrant,
        peer_node_id: [u8; 16],
    },
    RecvSealedCpuAttach {
        mux: MeshSessionMux,
        s_session: ScrubBytes<32>,
        h0: [u8; 32],
        cap_grant: CapGrant,
        peer_node_id: [u8; 16],
    },
    /// Phase 2b: Emit 1-RTT sealed `Tcompound` (`Walk("clone") -> Open -> Write -> Read`).
    SendCpuCloneCompound {
        mux: MeshSessionMux,
        s_session: ScrubBytes<32>,
        h0: [u8; 32],
        cap_grant: CapGrant,
        peer_node_id: [u8; 16],
        cpu_root_handle: StatefulHandle,
    },
    RecvCpuCloneCompound {
        mux: MeshSessionMux,
        s_session: ScrubBytes<32>,
        h0: [u8; 32],
        cap_grant: CapGrant,
        peer_node_id: [u8; 16],
    },
    Complete,
}

/// Drives the complete outbound `r9term` -> `cpu01` bootstrap, verifying `edge_cert` offline,
/// executing 1-RTT `Noise_IKpsk2`, negotiating a remote CPU namespace via `Tcompound`, and
/// returning a role-inverted Generation-1 `ReverseTermSession` ready to serve `/mnt/term`!
pub struct R9CpuBootstrapDriver<H: TranscriptHasher> {
    phase: CpuBootstrapPhase<H>,
    uname_buf: [u8; 32],
    uname_len: usize,
    remote_cmd_buf: [u8; 48],
    remote_cmd_len: usize,
    requested_msize: u32,
    datagram_mesh: bool,
}

impl<H: TranscriptHasher> R9CpuBootstrapDriver<H> {
    /// Offline pre-flight verification & Noise_IKpsk2 initialization:
    /// 1. Validates `edge_cert` (`CertFlags::NODE`) and `user_cert` (`CertFlags::NODE | USER`)
    ///    against `creds.trust_dir` (`MeshCert::verify_chain`), including group-mask attenuation.
    /// 2. Pre-computes `InitiatorHandshake` and scrubs the caller's `TerminalDialCredentials`
    ///    copy as soon as `InitiatorHandshake` takes ownership of `local_static_priv`.
    pub fn start<C: AeadPrimitives, D: Dh25519, V: Ed25519Verifier, R: CrlChecker>(
        crypto: &C,
        dh: &D,
        ed25519: &V,
        crl: &R,
        mut creds: TerminalDialCredentials,
    ) -> Result<Self, HandshakeError> {
        let dom_str = creds.domain_str()?;
        let _uname = creds.uname_str()?;
        let _cmd = creds.remote_cmd_str()?;
        let dom_hash = hash_auth_domain(crypto, dom_str);

        // 1. Verify target CPU / Edge gateway's responder MeshCert BEFORE sending a single packet!
        creds
            .edge_cert
            .verify_chain(
                crypto,
                ed25519,
                crl,
                &creds.trust_dir,
                &dom_hash,
                CertFlags::NODE,
                creds.observed_epoch,
                None,
            )
            .map_err(HandshakeError::EdgeCertInvalid)?;

        // 2. Self-check local user MeshCert matches our unwrapped Keystore private key
        let local_static_pub = dh.pubkey_from_secret(creds.local_static_priv.expose());
        creds
            .user_cert
            .verify_chain(
                crypto,
                ed25519,
                crl,
                &creds.trust_dir,
                &dom_hash,
                CertFlags::NODE | CertFlags::USER,
                creds.observed_epoch,
                Some(&local_static_pub),
            )
            .map_err(HandshakeError::UserCertInvalid)?;

        let auth_payload = ClientAuthPayload {
            auth_flags: AUTH_FLAG_HAS_CERT,
            reserved: [0; 3],
            client_epoch_le: creds.observed_epoch.to_le_bytes(),
            mount_flags_le: 0u16.to_le_bytes(),
            nonce_salt: creds.nonce_salt,
            cert: creds.user_cert,
        };

        // Instantiate Noise_IKpsk2 Initiator, transferring `local_static_priv` & `ephemeral_secret`
        let noise = InitiatorHandshake::new(
            crypto,
            creds.local_static_priv,
            local_static_pub,
            creds.ephemeral_secret,
            creds.edge_cert.static_x25519_pub,
            creds.psk,
        );

        let requested_msize = creds.requested_msize.clamp(16_384, 65_536);

        Ok(Self {
            phase: CpuBootstrapPhase::SendTversion {
                hasher: H::new(),
                noise,
                auth_payload,
            },
            uname_buf: creds.uname_buf,
            uname_len: creds.uname_len,
            remote_cmd_buf: creds.remote_cmd_buf,
            remote_cmd_len: creds.remote_cmd_len,
            requested_msize,
            datagram_mesh: creds.datagram_mesh,
        })
    }

    #[inline]
    fn uname(&self) -> &str {
        core::str::from_utf8(&self.uname_buf[..self.uname_len]).unwrap_or("glenda")
    }

    #[inline]
    fn remote_cmd(&self) -> &str {
        core::str::from_utf8(&self.remote_cmd_buf[..self.remote_cmd_len]).unwrap_or("rio")
    }

    /// Emits the next outbound wire frame into `tx_buf` (`(MeshLane, byte_len)` for AEAD frames;
    /// `MeshLane::Control` is reported as placeholder for plain bootstrap frames).
    pub fn poll_outbound<C: AeadPrimitives, D: Dh25519>(
        &mut self,
        crypto: &C,
        dh: &D,
        tx_buf: &mut [u8],
    ) -> Result<(MeshLane, usize), HandshakeError> {
        let prev = core::mem::replace(&mut self.phase, CpuBootstrapPhase::Complete);

        match prev {
            CpuBootstrapPhase::SendTversion {
                mut hasher,
                noise,
                auth_payload,
            } => {
                let n = encode_plain_version(100, self.requested_msize, DIALECT_AEAD, tx_buf)?;
                hasher.update(&tx_buf[..n]);
                self.phase = CpuBootstrapPhase::RecvRversion {
                    hasher,
                    noise,
                    auth_payload,
                };
                Ok((MeshLane::Control, n))
            }

            CpuBootstrapPhase::SendTauth {
                mut hasher,
                noise,
                msg1,
                negotiated_msize,
            } => {
                let n = encode_plain_tauth(
                    BOOTSTRAP_TAG,
                    BOOTSTRAP_AFID,
                    self.uname(),
                    "/mnt/cpu",
                    tx_buf,
                )?;
                hasher.update(&tx_buf[..n]);
                self.phase = CpuBootstrapPhase::RecvRauth {
                    hasher,
                    noise,
                    msg1,
                    negotiated_msize,
                };
                Ok((MeshLane::Control, n))
            }

            CpuBootstrapPhase::SendMsg1 {
                mut hasher,
                noise,
                mut msg1,
                negotiated_msize,
            } => {
                let n = encode_plain_twrite(BOOTSTRAP_TAG, BOOTSTRAP_AFID, 0, &msg1, tx_buf)?;
                msg1.fill(0);
                hasher.update(&tx_buf[..n]);
                self.phase = CpuBootstrapPhase::RecvRwriteMsg1 {
                    hasher,
                    noise,
                    negotiated_msize,
                };
                Ok((MeshLane::Control, n))
            }

            CpuBootstrapPhase::SendTreadMsg2 {
                mut hasher,
                noise,
                negotiated_msize,
            } => {
                let n = encode_plain_tread(
                    BOOTSTRAP_TAG,
                    BOOTSTRAP_AFID,
                    0,
                    MSG2_LEN as u32,
                    tx_buf,
                )?;
                hasher.update(&tx_buf[..n]);
                self.phase = CpuBootstrapPhase::RecvRreadMsg2 {
                    hasher,
                    noise,
                    negotiated_msize,
                };
                Ok((MeshLane::Control, n))
            }

            CpuBootstrapPhase::SendSealedCpuAttach {
                mut mux,
                s_session,
                h0,
                cap_grant,
                peer_node_id,
            } => {
                let mut tlv_buf = [0u8; 40];
                let mut tw = TlvWriter::new(&mut tlv_buf);
                tw.push_cap_token(&cap_grant.cap_token)?;
                let (ext_mask, ext_len) = tw.finish();

                let hdr_off = 28 + (ext_len as usize) + 16;
                let body_len = encode_attach_body(
                    CPU_ROOT_FID,
                    crate::wire_aead::NOFID,
                    self.uname(),
                    "/mnt/cpu",
                    &mut tx_buf[hdr_off..],
                )?;

                let total = mux.seal_in_place(
                    crypto,
                    MeshLane::Metadata,
                    Opcode::Tattach,
                    BOOTSTRAP_TAG,
                    FrameFlags::default(),
                    [0u8; 8],
                    ext_mask,
                    &tlv_buf[..ext_len as usize],
                    0,
                    body_len,
                    tx_buf,
                )?;

                self.phase = CpuBootstrapPhase::RecvSealedCpuAttach {
                    mux,
                    s_session,
                    h0,
                    cap_grant,
                    peer_node_id,
                };
                Ok((MeshLane::Metadata, total))
            }

            CpuBootstrapPhase::SendCpuCloneCompound {
                mut mux,
                s_session,
                h0,
                cap_grant,
                peer_node_id,
                cpu_root_handle,
            } => {
                // Build 1-RTT `Tcompound` (opcode 130) on `/mnt/cpu`:
                //   Op 0: Walk(base = cpu_root_handle, newfid = CLONE_WORK_FID, ["clone"]) -> sets FID_CURRENT
                //   Op 1: Open(FID_CURRENT, ORDWR = 2)
                //   Op 2: Write(FID_CURRENT, offset = 0, "reverse-aead msize=<N> cmd=<rio>\n")
                //   Op 3: Read(FID_CURRENT, offset = 0, count = 128)
                let hdr_off = 28 + 16;
                let body_len = encode_r9cpu_clone_tcompound(
                    mux.negotiated_msize,
                    self.remote_cmd(),
                    &mut tx_buf[hdr_off..],
                )?;

                let total = mux.seal_in_place(
                    crypto,
                    MeshLane::Control,
                    Opcode::Tcompound,
                    COMPOUND_TAG,
                    FrameFlags::default(),
                    cpu_root_handle.to_wire(),
                    0,
                    &[],
                    0,
                    body_len,
                    tx_buf,
                )?;

                let _ = dh;
                self.phase = CpuBootstrapPhase::RecvCpuCloneCompound {
                    mux,
                    s_session,
                    h0,
                    cap_grant,
                    peer_node_id,
                };
                Ok((MeshLane::Control, total))
            }

            other => {
                self.phase = other;
                Ok((MeshLane::Control, 0))
            }
        }
    }

    /// Processes an inbound frame (`rx_frame`) during Phase 1 or Phase 2.
    /// Returns `Ok(Some(ReverseTermSession))` the moment `Rcompound` confirms `/mnt/cpu/clone`
    /// and Generation-1 role inversion into `/mnt/term` completes!
    pub fn on_inbound<C: AeadPrimitives, D: Dh25519>(
        &mut self,
        crypto: &C,
        dh: &D,
        rx_lane: MeshLane,
        rx_frame: &mut [u8],
    ) -> Result<Option<ReverseTermSession<H>>, HandshakeError> {
        let prev = core::mem::replace(&mut self.phase, CpuBootstrapPhase::Complete);

        match prev {
            CpuBootstrapPhase::RecvRversion {
                mut hasher,
                mut noise,
                auth_payload,
            } => {
                let (op, _tag, body) = parse_plain_header(rx_frame)?;
                if op != Opcode::Rversion as u8 {
                    return Err(HandshakeError::UnexpectedReplyOpcode(op));
                }
                if body.len() < 6 {
                    return Err(HandshakeError::MalformedPlainFrame);
                }
                let srv_msize = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
                let ver_len = u16::from_le_bytes([body[4], body[5]]) as usize;
                if body.len() < 6 + ver_len || &body[6..6 + ver_len] != DIALECT_AEAD {
                    return Err(HandshakeError::VersionDowngradeRejected);
                }
                hasher.update(rx_frame);

                // Pre-compute 296-byte Noise_IKpsk2 Message 1 (`-> e, es, s, ss`)
                let mut msg1 = [0u8; MSG1_LEN];
                noise.write_msg1(crypto, dh, &auth_payload, &mut msg1)?;

                self.phase = CpuBootstrapPhase::SendTauth {
                    hasher,
                    noise,
                    msg1,
                    negotiated_msize: srv_msize.min(self.requested_msize),
                };
                Ok(None)
            }

            CpuBootstrapPhase::RecvRauth {
                mut hasher,
                noise,
                msg1,
                negotiated_msize,
            } => {
                let (op, _tag, _body) = parse_plain_header(rx_frame)?;
                if op == Opcode::Rerror as u8 {
                    return Err(HandshakeError::ServerReturnedRerror);
                }
                if op != Opcode::Rauth as u8 {
                    return Err(HandshakeError::UnexpectedReplyOpcode(op));
                }
                hasher.update(rx_frame);
                self.phase = CpuBootstrapPhase::SendMsg1 {
                    hasher,
                    noise,
                    msg1,
                    negotiated_msize,
                };
                Ok(None)
            }

            CpuBootstrapPhase::RecvRwriteMsg1 {
                mut hasher,
                noise,
                negotiated_msize,
            } => {
                let (op, _tag, body) = parse_plain_header(rx_frame)?;
                if op == Opcode::Rerror as u8 {
                    return Err(HandshakeError::ServerReturnedRerror);
                }
                if op != Opcode::Rwrite as u8 || body.len() < 4 {
                    return Err(HandshakeError::UnexpectedReplyOpcode(op));
                }
                let written = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;
                if written != MSG1_LEN {
                    return Err(HandshakeError::MalformedPlainFrame);
                }
                hasher.update(rx_frame);
                self.phase = CpuBootstrapPhase::SendTreadMsg2 {
                    hasher,
                    noise,
                    negotiated_msize,
                };
                Ok(None)
            }

            CpuBootstrapPhase::RecvRreadMsg2 {
                mut hasher,
                noise,
                negotiated_msize,
            } => {
                let (op, _tag, body) = parse_plain_header(rx_frame)?;
                if op == Opcode::Rerror as u8 {
                    return Err(HandshakeError::ServerReturnedRerror);
                }
                if op != Opcode::Rread as u8 || body.len() < 4 + MSG2_LEN {
                    return Err(HandshakeError::UnexpectedReplyOpcode(op));
                }
                let count = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;
                if count != MSG2_LEN {
                    return Err(HandshakeError::MalformedPlainFrame);
                }
                hasher.update(rx_frame);

                let mut msg2 = [0u8; MSG2_LEN];
                msg2.copy_from_slice(&body[4..4 + MSG2_LEN]);

                // `read_msg2` consumes `InitiatorHandshake` by value, automatically zeroizing
                // both `local_ephem_sec` AND `local_static_sec` (`ScrubBytes::Drop`)!
                let outcome = noise.read_msg2(crypto, dh, &msg2)?;
                let h0 = hasher.finalize();

                let mux = MeshSessionMux::bootstrap(
                    crypto,
                    Direction::ClientToServer, // Physical initiator TX
                    Direction::ServerToClient, // Physical initiator RX
                    h0,
                    outcome.session_secret.expose(),
                    negotiated_msize,
                    self.datagram_mesh,
                );

                self.phase = CpuBootstrapPhase::SendSealedCpuAttach {
                    mux,
                    s_session: outcome.session_secret,
                    h0,
                    cap_grant: outcome.cap_grant,
                    peer_node_id: outcome.peer_node_id,
                };
                Ok(None)
            }

            CpuBootstrapPhase::RecvSealedCpuAttach {
                mut mux,
                s_session,
                h0,
                cap_grant,
                peer_node_id,
            } => {
                let verified = mux.verify_header_stage(crypto, rx_lane, rx_frame)?;
                mux.finalize_ingress_packet(crypto, rx_lane, &verified, rx_frame, true, 0)?;

                if verified.header.msg_type == Opcode::Rerror as u8 {
                    return Err(HandshakeError::ServerReturnedRerror);
                }
                if verified.header.msg_type != Opcode::Rattach as u8
                    || verified.ciphertext_len < 21
                {
                    return Err(HandshakeError::UnexpectedReplyOpcode(
                        verified.header.msg_type,
                    ));
                }

                let pt = &rx_frame
                    [verified.ciphertext_offset..verified.ciphertext_offset + verified.ciphertext_len];
                let mut raw_h = [0u8; 8];
                raw_h.copy_from_slice(&pt[13..21]);
                let cpu_root_handle = StatefulHandle::from_wire(raw_h)?;

                self.phase = CpuBootstrapPhase::SendCpuCloneCompound {
                    mux,
                    s_session,
                    h0,
                    cap_grant,
                    peer_node_id,
                    cpu_root_handle,
                };
                Ok(None)
            }

            CpuBootstrapPhase::RecvCpuCloneCompound {
                mut mux,
                mut s_session,
                h0,
                cap_grant,
                peer_node_id,
            } => {
                let verified = mux.verify_header_stage(crypto, rx_lane, rx_frame)?;
                mux.finalize_ingress_packet(crypto, rx_lane, &verified, rx_frame, true, 0)?;

                if verified.header.msg_type == Opcode::Rerror as u8 {
                    s_session.scrub();
                    mux.zeroize_all();
                    return Err(HandshakeError::ServerReturnedRerror);
                }
                if verified.header.msg_type != Opcode::Rcompound as u8 {
                    s_session.scrub();
                    mux.zeroize_all();
                    return Err(HandshakeError::UnexpectedReplyOpcode(
                        verified.header.msg_type,
                    ));
                }

                let pt = &rx_frame
                    [verified.ciphertext_offset..verified.ciphertext_offset + verified.ciphertext_len];
                let grant = parse_r9cpu_compound_reply(pt)?;

                // ── Phase 3: Cryptographic Role-Inversion Cutover (Gen 0 -> Gen 1) ──
                // Bind `H_0`, `cpu_session_id`, and `server_epoch` into `H_rev` and `S_role_flip`,
                // then wipe Gen-0 keys and `s_session` from memory!
                let (rev_mux, expected_term_cap) = derive_reverse_term_gen1_mux::<H, C>(
                    crypto,
                    &h0,
                    s_session.expose(),
                    grant.cpu_session_id,
                    grant.server_epoch,
                    &grant.term_cap_nonce,
                    mux.negotiated_msize,
                    self.datagram_mesh,
                );
                s_session.scrub();
                mux.zeroize_all();

                self.phase = CpuBootstrapPhase::Complete;
                Ok(Some(ReverseTermSession {
                    mux: rev_mux,
                    cpu_session_id: grant.cpu_session_id,
                    server_epoch: grant.server_epoch,
                    peer_node_id,
                    authenticated_uid: u32::from_le_bytes(cap_grant.principal_uid_le),
                    authenticated_groups: u64::from_le_bytes(cap_grant.groups_mask_le),
                    expected_term_cap,
                    term_attached: false,
                    rekey: TermRekeyResponder::Idle,
                }))
            }

            CpuBootstrapPhase::Complete => Err(HandshakeError::MalformedPlainFrame),
            other => {
                self.phase = other;
                Err(HandshakeError::MalformedPlainFrame)
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Phase 3: Live Reverse-Mount `/mnt/term` Responder Session & Re-Key Responder
// -----------------------------------------------------------------------------

struct ParsedCpuCloneGrant {
    cpu_session_id: u32,
    server_epoch: u16,
    term_cap_nonce: [u8; 16],
}

enum TermRekeyResponder<H: TranscriptHasher> {
    Idle,
    /// Mirrors `ServerRekeyResponder` in `port/src/exportfs.rs` when `cpu01`'s `devmnt`
    /// triggers a `1 << 48` or epoch-rotation in-band re-key on `/mnt/term`!
    AwaitClientMarker { next_h: [u8; 32] },
    _Phantom(core::marker::PhantomData<H>),
}

/// Active role-inverted `/mnt/term` session on `r9term` (Android):
/// - Receives sealed `T-messages` (`Tattach`, `Twalk`, `Topen`, `Tread`, `Twrite`, `Tflush`, `Tcompound`)
///   from `cpu01`'s kernel `devmnt` on `Direction::ServerToClient` (Gen >= 1).
/// - Seals `R-messages` (`Rattach`, `Rwalk`, `Ropen`, `Rread`, `Rwrite`, `Rflush`, `Rcompound`)
///   from `r9term-vfs` onto `Direction::ClientToServer` (Gen >= 1).
pub struct ReverseTermSession<H: TranscriptHasher> {
    pub mux: MeshSessionMux,
    pub cpu_session_id: u32,
    pub server_epoch: u16,
    pub peer_node_id: [u8; 16],
    pub authenticated_uid: u32,
    pub authenticated_groups: u64,
    /// Single-session 32-byte `EXT_CAP_TOKEN` that `cpu01` MUST present on its reverse `Tattach`
    /// to `/mnt/term`, preventing cross-session confusion on multi-tenant CPU nodes!
    pub expected_term_cap: [u8; 32],
    pub term_attached: bool,
    rekey: TermRekeyResponder<H>,
}

/// Decrypted request envelope handed up to `r9term-vfs` (`Term9pServer`) for device dispatch.
pub struct InboundTermRequest<'a> {
    pub lane: MeshLane,
    pub opcode: Opcode,
    pub tag: u16,
    pub fid_handle: [u8; 8],
    pub ext_obinary: bool,
    pub body: &'a [u8],
}

impl<H: TranscriptHasher> ReverseTermSession<H> {
    /// Decrypts and authenticates an inbound `9P2000.aead` packet arriving from `cpu01` on `rx_lane`.
    /// Enforces `expected_term_cap` on the opening reverse `Tattach` so only the isolated namespace
    /// spawned by our `Tcompound` `/mnt/cpu/clone` transaction can mount this phone's `/mnt/term`!
    pub fn open_inbound_request<'a, C: AeadPrimitives>(
        &mut self,
        crypto: &C,
        rx_lane: MeshLane,
        rx_pkt: &'a mut [u8],
    ) -> Result<Option<InboundTermRequest<'a>>, HandshakeError> {
        let verified = self.mux.verify_header_stage(crypto, rx_lane, rx_pkt)?;
        let op = Opcode::from_u8(verified.header.msg_type)?;
        let param_len = match op {
            Opcode::Twrite => 12,
            Opcode::Tstream => 20,
            _ => 0,
        };

        self.mux
            .finalize_ingress_packet(crypto, rx_lane, &verified, rx_pkt, true, param_len)?;

        // Handle `NOTAG` (`0xFFFF`) control frames (such as `Trekey(MARKER)`) transparently
        if verified.header.tag() == NOTAG {
            let pt = &rx_pkt
                [verified.ciphertext_offset..verified.ciphertext_offset + verified.ciphertext_len];
            self.handle_notag_control(crypto, op, pt)?;
            return Ok(None);
        }

        // Enforce mandatory reverse `EXT_CAP_TOKEN` proof on initial `Tattach` (or before attach completes)
        if !self.term_attached {
            if op != Opcode::Tattach {
                return Err(HandshakeError::UnexpectedReplyOpcode(op as u8));
            }
            let Some(ref presented_cap) = verified.extensions.cap_token else {
                return Err(HandshakeError::ReverseAttachCapMismatch);
            };
            if !crypto.ct_eq(presented_cap, &self.expected_term_cap) {
                return Err(HandshakeError::ReverseAttachCapMismatch);
            }
            self.term_attached = true;
        } else if let Some(ref presented_cap) = verified.extensions.cap_token {
            if !crypto.ct_eq(presented_cap, &self.expected_term_cap) {
                return Err(HandshakeError::ReverseAttachCapMismatch);
            }
        }

        let body = &rx_pkt
            [verified.ciphertext_offset..verified.ciphertext_offset + verified.ciphertext_len];

        Ok(Some(InboundTermRequest {
            lane: rx_lane,
            opcode: op,
            tag: verified.header.tag(),
            fid_handle: verified.header.fid_handle,
            ext_obinary: verified.extensions.obinary,
            body,
        }))
    }

    /// Seals an outbound `R-message` (`Rattach`, `Rwalk`, `Ropen`, `Rread`, `Rwrite`, `Rflush`,
    /// `Rcompound`, `Rerror`) produced by `r9term-vfs` onto `out_lane`.
    /// When `page_aligned_bulk == true` (4 KB reads from `/mnt/term/android/storage/*`), asserts
    /// `FrameFlags::PAGE_ALIGNED` with `param_len = 4` so `cpu01`'s `ds/aead_pager` can lazy-fault!
    #[allow(clippy::too_many_arguments)]
    pub fn seal_outbound_reply<C: AeadPrimitives>(
        &mut self,
        crypto: &C,
        out_lane: MeshLane,
        reply_op: Opcode,
        tag: u16,
        fid_handle: [u8; 8],
        ext_mask: u16,
        tlv_bytes: &[u8],
        body_len: usize,
        page_aligned_bulk: bool,
        tx_pkt: &mut [u8],
    ) -> Result<usize, HandshakeError> {
        let (flags, param_len) = if page_aligned_bulk && reply_op == Opcode::Rread {
            (FrameFlags(FrameFlags::PAGE_ALIGNED), 4usize)
        } else {
            (FrameFlags::default(), 0usize)
        };

        let total = self.mux.seal_in_place(
            crypto,
            out_lane,
            reply_op,
            tag,
            flags,
            fid_handle,
            ext_mask,
            tlv_bytes,
            param_len,
            body_len,
            tx_pkt,
        )?;
        Ok(total)
    }

    fn handle_notag_control<C: AeadPrimitives>(
        &mut self,
        crypto: &C,
        op: Opcode,
        pt: &[u8],
    ) -> Result<(), HandshakeError> {
        match op {
            Opcode::Trekey => {
                if pt.len() != TREKEY_BODY_LEN || pt[0] != REKEY_KIND_MARKER {
                    self.mux.zeroize_all();
                    return Err(HandshakeError::Wire(WireError::UnexpectedRekeyMessage));
                }
                let _confirm = self.mux.on_peer_rekey_marker(crypto)?;
                self.rekey = TermRekeyResponder::Idle;
                Ok(())
            }
            Opcode::Rrekey => {
                if pt.len() != TREKEY_BODY_LEN || pt[0] != REKEY_KIND_ACK {
                    self.mux.zeroize_all();
                    return Err(HandshakeError::Wire(WireError::UnexpectedRekeyMessage));
                }
                let ack_gen = u32::from_le_bytes([pt[1], pt[2], pt[3], pt[4]]);
                let mut confirm = [0u8; 32];
                confirm.copy_from_slice(&pt[5..37]);
                self.mux.on_peer_rekey_ack(crypto, ack_gen, &confirm)?;
                Ok(())
            }
            _ => {
                let _ = AFID_REKEY;
                Err(HandshakeError::Wire(WireError::UnexpectedRekeyMessage))
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Generation-1 Role-Inversion Key Derivation & `Tcompound` Framing Helpers
// -----------------------------------------------------------------------------

/// Derives the clean Generation-1 `MeshSessionMux` and per-session `expected_term_cap`
/// for Phase 3 (`/mnt/term` reverse export):
/// - `r9term` TX keeps `Direction::ClientToServer` at `tx_gen = 1, seq = 0`
/// - `r9term` RX keeps `Direction::ServerToClient` at `rx_gen = 1, seq = 0`
#[allow(clippy::too_many_arguments)]
fn derive_reverse_term_gen1_mux<H: TranscriptHasher, C: AeadPrimitives>(
    crypto: &C,
    h0: &[u8; 32],
    s_session: &[u8; 32],
    cpu_session_id: u32,
    server_epoch: u16,
    term_cap_nonce: &[u8; 16],
    negotiated_msize: u32,
    datagram_mesh: bool,
) -> (MeshSessionMux, [u8; 32]) {
    let mut bind_info = [0u8; 32 + 4 + 2 + 16];
    bind_info[0..32].copy_from_slice(h0);
    bind_info[32..36].copy_from_slice(&cpu_session_id.to_le_bytes());
    bind_info[36..38].copy_from_slice(&server_epoch.to_le_bytes());
    bind_info[38..54].copy_from_slice(term_cap_nonce);

    // 1. Transcript hash `H_rev` binding Phase-1 `H_0` to the allocated `/mnt/cpu/<sid>` slot
    let mut rev_hasher = H::new();
    rev_hasher.update(b"r9cpu reverse cutover");
    rev_hasher.update(&bind_info);
    let h_rev = rev_hasher.finalize();

    // 2. Forward-secret Generation-1 session secret `S_role_flip`
    let s_role_flip = crypto.keyed_blake3(s_session, b"r9cpu role flip", &bind_info);

    // 3. Per-session reverse `EXT_CAP_TOKEN` expected on `cpu01`'s opening `Tattach("/mnt/term")`
    let expected_term_cap = crypto.keyed_blake3(&s_role_flip, b"r9cpu term cap", &h_rev);

    // 4. Construct `MeshSessionMux` directly at Generation 1 (`tx_gen = 1`, `rx_gen = 1`)
    let prk = crypto.hkdf_extract(&h_rev, &s_role_flip);
    let tx_lanes = MeshLane::ALL.map(|lane| {
        LaneKeys::derive(crypto, prk.expose(), Direction::ClientToServer, lane, 1)
    });
    let rx_lanes = MeshLane::ALL.map(|lane| RxLaneState {
        keys: LaneKeys::derive(crypto, prk.expose(), Direction::ServerToClient, lane, 1),
        window: ReplayWindow::new(),
    });

    let mux = MeshSessionMux::from_generation_keys(
        1,
        1,
        h_rev,
        tx_lanes,
        rx_lanes,
        negotiated_msize,
        datagram_mesh,
    );
    (mux, expected_term_cap)
}

/// Encodes the 4-step `Tcompound` (`130`) body executed against `/mnt/cpu`:
///   `nops[2] = 4`
///   `[0] Twalk (110)`: `newfid = CLONE_WORK_FID, nwname = 1, "clone"` (advances `FID_CURRENT`)
///   `[1] Topen (112)`: `fid = FID_CURRENT, mode = ORDWR (2)`
///   `[2] Twrite(118)`: `fid = FID_CURRENT, offset = 0, "reverse-aead msize=<M> cmd=<C>\n"`
///   `[3] Tread (116)`: `fid = FID_CURRENT, offset = 0, count = 128`
fn encode_r9cpu_clone_tcompound(
    msize: u32,
    remote_cmd: &str,
    out: &mut [u8],
) -> Result<usize, HandshakeError> {
    // Format compact control command without heap allocation using stack buffer
    let mut ctl_line = [0u8; 128];
    let mut cpos = 0usize;
    cpos += copy_slice(&mut ctl_line[cpos..], b"reverse-aead msize=");
    cpos += write_u32_ascii(msize, &mut ctl_line[cpos..]);
    cpos += copy_slice(&mut ctl_line[cpos..], b" cmd=");
    cpos += copy_slice(&mut ctl_line[cpos..], remote_cmd.as_bytes());
    ctl_line[cpos] = b'\n';
    cpos += 1;

    let needed = 2 + (1 + 4 + 4 + 2 + 2 + 5) + (1 + 4 + 1) + (1 + 4 + 8 + 4 + cpos) + (1 + 4 + 8 + 4);
    if out.len() < needed {
        return Err(HandshakeError::Wire(WireError::BufferTooSmall));
    }

    let mut p = 0usize;
    out[p..p + 2].copy_from_slice(&4u16.to_le_bytes()); // nops = 4
    p += 2;

    // Op 0: Twalk(base = header.fid_handle, newfid = CLONE_WORK_FID, ["clone"])
    out[p] = Opcode::Twalk as u8;
    p += 1;
    out[p..p + 4].copy_from_slice(&CPU_ROOT_FID.to_le_bytes());
    p += 4;
    out[p..p + 4].copy_from_slice(&CLONE_WORK_FID.to_le_bytes());
    p += 4;
    out[p..p + 2].copy_from_slice(&1u16.to_le_bytes());
    p += 2;
    out[p..p + 2].copy_from_slice(&5u16.to_le_bytes());
    p += 2;
    out[p..p + 5].copy_from_slice(b"clone");
    p += 5;

    // Op 1: Topen(fid = FID_CURRENT, mode = ORDWR (2))
    out[p] = Opcode::Topen as u8;
    p += 1;
    out[p..p + 4].copy_from_slice(&FID_CURRENT.to_le_bytes());
    p += 4;
    out[p] = 0x02; // ORDWR
    p += 1;

    // Op 2: Twrite(fid = FID_CURRENT, offset = 0, ctl_line)
    out[p] = Opcode::Twrite as u8;
    p += 1;
    out[p..p + 4].copy_from_slice(&FID_CURRENT.to_le_bytes());
    p += 4;
    out[p..p + 8].copy_from_slice(&0u64.to_le_bytes());
    p += 8;
    out[p..p + 4].copy_from_slice(&(cpos as u32).to_le_bytes());
    p += 4;
    out[p..p + cpos].copy_from_slice(&ctl_line[..cpos]);
    p += cpos;

    // Op 3: Tread(fid = FID_CURRENT, offset = 0, count = 128)
    out[p] = Opcode::Tread as u8;
    p += 1;
    out[p..p + 4].copy_from_slice(&FID_CURRENT.to_le_bytes());
    p += 4;
    out[p..p + 8].copy_from_slice(&0u64.to_le_bytes());
    p += 8;
    out[p..p + 4].copy_from_slice(&128u32.to_le_bytes());
    p += 4;

    Ok(p)
}

/// Parses `Rcompound` (`131`) returned by `cpusrv`, extracting the final `Rread` payload:
/// `"OK R9CPU1 sid=<u32> epoch=<u16> nonce=<32-hex>\n"`.
fn parse_r9cpu_compound_reply(pt: &[u8]) -> Result<ParsedCpuCloneGrant, HandshakeError> {
    if pt.len() < 2 {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }
    let nresults = u16::from_le_bytes([pt[0], pt[1]]) as usize;
    if nresults != 4 {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }

    // Scan past Op 0 (Rwalk), Op 1 (Ropen), Op 2 (Rwrite) to Op 3 (Rread)
    let mut p = 2usize;

    // [0] Rwalk: op[1] + nwqid[2] + nwqid*13 + optional minted_handle[8]
    if p + 3 > pt.len() || pt[p] != Opcode::Rwalk as u8 {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }
    let nwqid = u16::from_le_bytes([pt[p + 1], pt[p + 2]]) as usize;
    p += 3 + nwqid * 13 + 8;

    // [1] Ropen: op[1] + qid[13] + iounit[4]
    if p + 18 > pt.len() || pt[p] != Opcode::Ropen as u8 {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }
    p += 18;

    // [2] Rwrite: op[1] + count[4]
    if p + 5 > pt.len() || pt[p] != Opcode::Rwrite as u8 {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }
    p += 5;

    // [3] Rread: op[1] + count[4] + ascii_grant[count]
    if p + 5 > pt.len() || pt[p] != Opcode::Rread as u8 {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }
    let rlen = u32::from_le_bytes([pt[p + 1], pt[p + 2], pt[p + 3], pt[p + 4]]) as usize;
    p += 5;
    if p + rlen > pt.len() {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }

    let line = &pt[p..p + rlen];
    if !line.starts_with(R9CPU_ACK_PREFIX) {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }
    let text = core::str::from_utf8(&line[R9CPU_ACK_PREFIX.len()..])
        .map_err(|_| HandshakeError::MalformedR9CpuGrant)?
        .trim();

    let mut sid: Option<u32> = None;
    let mut epoch: Option<u16> = None;
    let mut term_cap_nonce = [0u8; 16];
    let mut has_nonce = false;

    for tok in text.split(' ') {
        let Some((k, v)) = tok.split_once('=') else { continue };
        match k {
            "sid" => sid = v.parse().ok(),
            "epoch" => epoch = v.parse().ok(),
            "nonce" => {
                decode_hex_16(v, &mut term_cap_nonce)?;
                has_nonce = true;
            }
            _ => {}
        }
    }

    Ok(ParsedCpuCloneGrant {
        cpu_session_id: sid.ok_or(HandshakeError::MalformedR9CpuGrant)?,
        server_epoch: epoch.ok_or(HandshakeError::MalformedR9CpuGrant)?,
        term_cap_nonce: if has_nonce {
            term_cap_nonce
        } else {
            return Err(HandshakeError::MalformedR9CpuGrant);
        },
    })
}

// --- Allocation-Free Plain-9P2000 & ASCII Formatting Helpers ---

fn copy_slice(dst: &mut [u8], src: &[u8]) -> usize {
    let n = dst.len().min(src.len());
    dst[..n].copy_from_slice(&src[..n]);
    n
}

fn write_u32_ascii(mut val: u32, out: &mut [u8]) -> usize {
    let mut tmp = [0u8; 10];
    let mut i = 10usize;
    if val == 0 {
        out[0] = b'0';
        return 1;
    }
    while val > 0 {
        i -= 1;
        tmp[i] = b'0' + (val % 10) as u8;
        val /= 10;
    }
    copy_slice(out, &tmp[i..])
}

fn decode_hex_16(hex: &str, out: &mut [u8; 16]) -> Result<(), HandshakeError> {
    if hex.len() != 32 {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }
    let b = hex.as_bytes();
    for i in 0..16 {
        let hi = hex_nibble(b[2 * i])?;
        let lo = hex_nibble(b[2 * i + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(())
}

fn hex_nibble(c: u8) -> Result<u8, HandshakeError> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(HandshakeError::MalformedR9CpuGrant),
    }
}

fn encode_plain_version(
    op: u8,
    msize: u32,
    dialect: &[u8],
    out: &mut [u8],
) -> Result<usize, HandshakeError> {
    let total = 7 + 4 + 2 + dialect.len();
    if out.len() < total {
        return Err(HandshakeError::Wire(WireError::BufferTooSmall));
    }
    out[0..4].copy_from_slice(&(total as u32).to_le_bytes());
    out[4] = op;
    out[5..7].copy_from_slice(&NOTAG.to_le_bytes());
    out[7..11].copy_from_slice(&msize.to_le_bytes());
    out[11..13].copy_from_slice(&(dialect.len() as u16).to_le_bytes());
    out[13..total].copy_from_slice(dialect);
    Ok(total)
}

fn encode_tauth_body(
    afid: u32,
    uname: &str,
    aname: &str,
    out: &mut [u8],
) -> Result<usize, HandshakeError> {
    let ub = uname.as_bytes();
    let ab = aname.as_bytes();
    let len = 4 + 2 + ub.len() + 2 + ab.len();
    if out.len() < len {
        return Err(HandshakeError::Wire(WireError::BufferTooSmall));
    }
    out[0..4].copy_from_slice(&afid.to_le_bytes());
    out[4..6].copy_from_slice(&(ub.len() as u16).to_le_bytes());
    out[6..6 + ub.len()].copy_from_slice(ub);
    let a_off = 6 + ub.len();
    out[a_off..a_off + 2].copy_from_slice(&(ab.len() as u16).to_le_bytes());
    out[a_off + 2..len].copy_from_slice(ab);
    Ok(len)
}

fn encode_attach_body(
    fid: u32,
    afid: u32,
    uname: &str,
    aname: &str,
    out: &mut [u8],
) -> Result<usize, HandshakeError> {
    if out.len() < 4 {
        return Err(HandshakeError::Wire(WireError::BufferTooSmall));
    }
    out[0..4].copy_from_slice(&fid.to_le_bytes());
    let rest = encode_tauth_body(afid, uname, aname, &mut out[4..])?;
    Ok(4 + rest)
}

fn encode_plain_tauth(
    tag: u16,
    afid: u32,
    uname: &str,
    aname: &str,
    out: &mut [u8],
) -> Result<usize, HandshakeError> {
    let body_len = encode_tauth_body(afid, uname, aname, &mut out[7..])?;
    let total = 7 + body_len;
    out[0..4].copy_from_slice(&(total as u32).to_le_bytes());
    out[4] = Opcode::Tauth as u8;
    out[5..7].copy_from_slice(&tag.to_le_bytes());
    Ok(total)
}

fn encode_plain_twrite(
    tag: u16,
    fid: u32,
    offset: u64,
    data: &[u8],
    out: &mut [u8],
) -> Result<usize, HandshakeError> {
    let total = 7 + 4 + 8 + 4 + data.len();
    if out.len() < total {
        return Err(HandshakeError::Wire(WireError::BufferTooSmall));
    }
    out[0..4].copy_from_slice(&(total as u32).to_le_bytes());
    out[4] = Opcode::Twrite as u8;
    out[5..7].copy_from_slice(&tag.to_le_bytes());
    out[7..11].copy_from_slice(&fid.to_le_bytes());
    out[11..19].copy_from_slice(&offset.to_le_bytes());
    out[19..23].copy_from_slice(&(data.len() as u32).to_le_bytes());
    out[23..total].copy_from_slice(data);
    Ok(total)
}

fn encode_plain_tread(
    tag: u16,
    fid: u32,
    offset: u64,
    count: u32,
    out: &mut [u8],
) -> Result<usize, HandshakeError> {
    let total = 7 + 4 + 8 + 4;
    if out.len() < total {
        return Err(HandshakeError::Wire(WireError::BufferTooSmall));
    }
    out[0..4].copy_from_slice(&(total as u32).to_le_bytes());
    out[4] = Opcode::Tread as u8;
    out[5..7].copy_from_slice(&tag.to_le_bytes());
    out[7..11].copy_from_slice(&fid.to_le_bytes());
    out[11..19].copy_from_slice(&offset.to_le_bytes());
    out[19..23].copy_from_slice(&count.to_le_bytes());
    Ok(total)
}

fn parse_plain_header(buf: &[u8]) -> Result<(u8, u16, &[u8]), HandshakeError> {
    if buf.len() < 7 {
        return Err(HandshakeError::MalformedPlainFrame);
    }
    let sz = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if sz != buf.len() || sz < 7 {
        return Err(HandshakeError::MalformedPlainFrame);
    }
    Ok((buf[4], u16::from_le_bytes([buf[5], buf[6]]), &buf[7..]))
}
```

---

## 3. Server-Side Counterpart on `cpu01` (`sys/src/libstd_r9/examples/cpusrv/` Role Cutover)

On `cpu01`, `cpusrv` requires **zero kernel special-cases** beyond a single `devmnt` pre-seeded session descriptor (`mount_aead_prekeyed` via `#M/ctl` or internal `port/src/devmnt.rs` helper):

1. `exportfs` accepts the incoming TCP/UDP connection on port `564`, runs `ServerBootstrapDriver` (`port/src/exportfs.rs`), verifies `r9term`'s `MeshCert` chain via `/mnt/factotum/rpc` (automatically emitting the 56-byte `PopProofRecord` to `/mnt/enroll/pop` if this is the phone's very first post-QR handshake!), and routes `aname == "/mnt/cpu"` to `cpusrv`.
2. When `cpusrv` processes the `Tcompound` write `"reverse-aead msize=65536 cmd=rio\n"` on `/mnt/cpu/clone`:
   * Allocates `cpu_session_id = 7` and reads 16 bytes of fresh `term_cap_nonce` from `/dev/random`.
   * Returns `"OK R9CPU1 sid=7 epoch=4 nonce=<32-hex>\n"` in the `Rcompound` reply—the **final** Generation-0 frame transmitted on `Direction::ServerToClient`.
   * Calls `derive_reverse_term_gen1_mux` (with inverted TX/RX directions: `cpu01` TX = `Direction::ServerToClient` Gen 1, `cpu01` RX = `Direction::ClientToServer` Gen 1) and forks an isolated user session process:
     ```rc
     # Inside the newly forked UID=principal_uid, groups=groups_mask namespace on cpu01:
     # 1. Kernel devmnt attaches pre-keyed Gen-1 channel at /mnt/term using `expected_term_cap`
     bind -b /mnt/term/dev /dev
     bind -c /mnt/term/android /n/android
     exec /bin/rc /rc/bin/cpurc -c 'rio'
     ```

---

## 4. Async Tokio Transport Loop Integration (`r9term` Session Task)

On the Android side, `r9term-vfs::SessionRuntime::spawn_cpu_session` wraps `R9CpuBootstrapDriver` and `ReverseTermSession` inside a dedicated Tokio task with length-delimited TCP framing (reading the 4-byte little-endian `size` field of both plain bootstrap frames and 28-byte `AeadHeader` packets—note `AeadHeader::verify_header_mac` validates `size` **before** allocating any buffer larger than 64 bytes!):

```rust
// Excerpt: `r9term-vfs/src/session_loop.rs` (`#![forbid(unsafe_code)]`)
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use r9term_proto::handshake::{R9CpuBootstrapDriver, ReverseTermSession, TranscriptHasher};
use r9term_proto::mux::MeshLane;

pub async fn run_mobile_cpu_session<H, C, D>(
    mut stream: TcpStream,
    crypto: C,
    dh: D,
    mut bootstrap: R9CpuBootstrapDriver<H>,
) -> Result<ReverseTermSession<H>, &'static str>
where
    H: TranscriptHasher,
    C: crypto::lane::AeadPrimitives,
    D: crypto::noise_ik::Dh25519,
{
    let mut tx_buf = vec![0u8; 65_536];
    let mut rx_buf = vec![0u8; 65_536];

    loop {
        // 1. Emit next outbound bootstrap / Tcompound frame
        let (_lane, tx_len) = bootstrap
            .poll_outbound(&crypto, &dh, &mut tx_buf)
            .map_err(|_| "r9cpu outbound bootstrap failed")?;
        if tx_len > 0 {
            stream
                .write_all(&tx_buf[..tx_len])
                .await
                .map_err(|_| "socket write failed during bootstrap")?;
        }

        // 2. Read 4-byte little-endian 9P / 9P2000.aead frame size prefix
        let mut sz_hdr = [0u8; 4];
        stream
            .read_exact(&mut sz_hdr)
            .await
            .map_err(|_| "socket EOF during bootstrap")?;
        let frame_len = u32::from_le_bytes(sz_hdr) as usize;
        if !(7..=65_536).contains(&frame_len) {
            return Err("bootstrap frame length out of bounds");
        }

        rx_buf[0..4].copy_from_slice(&sz_hdr);
        stream
            .read_exact(&mut rx_buf[4..frame_len])
            .await
            .map_err(|_| "truncated bootstrap frame")?;

        // Extract lane from `AeadHeader.flags_and_lane` (byte 7, bits 0..2) once in AEAD mode
        let rx_lane = MeshLane::from_wire_bits(rx_buf[7] & 0x03).unwrap_or(MeshLane::Metadata);

        // 3. Advance state machine; exits loop as soon as Gen-1 role cutover completes!
        if let Some(reverse_session) = bootstrap
            .on_inbound(&crypto, &dh, rx_lane, &mut rx_buf[..frame_len])
            .map_err(|_| "r9cpu inbound authentication or clone rejected")?
        {
            return Ok(reverse_session);
        }
    }
}
```

---

## 5. Host Loopback & Cryptographic Gate Suite (`r9term-proto/tests/handshake_gates.rs`)

These four deterministic `#![forbid(unsafe_code)]` tests run in `cargo test` on the host, driving `R9CpuBootstrapDriver` back-to-back in memory against `port/src/exportfs.rs` (`ServerBootstrapDriver` + `ExportSession`):

1. **`r9cpu_bootstrap_and_role_flip_end_to_end`:**
   * Enrolls a delegated user certificate (`enroll01` sub-CA `kid = 502` $\to$ `larry-phone` `serial = 100_001`) and `cpu01` gateway certificate (`kid = 1` $\to$ `cpu01` `serial = 2`).
   * Drives `R9CpuBootstrapDriver` against `ServerBootstrapDriver` through `Tversion`, `Tauth`, `Msg1` (`296 B`), `Msg2` (`112 B`), sealed `Tattach("/mnt/cpu")`, and 1-RTT `Tcompound` (`/mnt/cpu/clone`), asserting `H_0` transcript equality and successful cutover into `ReverseTermSession` at Generation 1.
   * Sends a sealed Generation-1 `Tattach("/mnt/term")` from simulated `cpu01` carrying `expected_term_cap`, followed by `Twalk("dev/draw/new")` and `Tread`, verifying round-trip AEAD decryption on both peers.
2. **`r9cpu_rejects_gen0_replay_after_role_flip`:**
   * Captures a valid AEAD-sealed packet from Phase 2 (`tx_gen = 0`), replays it into `ReverseTermSession::open_inbound_request` (`rx_gen = 1`), and asserts immediate pre-allocation `AeadHeader` MAC rejection.
3. **`r9cpu_rejects_wrong_term_cap_on_reverse_attach`:**
   * Flips 1 bit in the `EXT_CAP_TOKEN` TLV of `cpu01`'s opening reverse `Tattach("/mnt/term")` and asserts `Err(HandshakeError::ReverseAttachCapMismatch)` before `r9term-vfs` allocates any FID.
4. **`r9cpu_offline_edge_cert_chain_blocks_mitm_before_msg1`:**
   * Presents a rogue or revoked `edge_cert` (`RevokedSerial(2)` in `BootstrapFloorCrl` / `TestCrl`) to `R9CpuBootstrapDriver::start` and verifies `Err(HandshakeError::EdgeCertInvalid(CertError::RevokedSerial(2)))` fires **before** a single byte (`Tversion` or `Msg1`) is transmitted on the network.