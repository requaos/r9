# **Plan r9 factotum & 9P2000.aead Mesh Bring-Up Guide**

This document provides the complete architectural roadmap and implementation modules for bringing up peer-to-peer 9P2000.aead distributed mesh mounts, libstd\_r9 userland factotum (Noise\_IKpsk2), two-node exportfs / devmnt virtio-net mounts, and lazy zero-copy BulkPage demand paging across x86\_64 and aarch64.

## **1\. Crate Boundaries & Safety Contracts**

To preserve r9's workspace dependency graph—where crypto and ds have zero dependencies on port, port depends on both crypto and ds, sys builds userland binaries against libstd\_r9, and hardware instructions stay isolated in {x86\_64,aarch64}—the implementation splits across eleven canonical modules:

| Target Path | Environment & Safety Contract | Core Responsibility |
| :---- | :---- | :---- |
| crypto/src/lane.rs | \#\!\[no\_std\], \#\!\[forbid(unsafe\_code)\] | Per-(Direction, MeshLane, generation) HKDF key derivation, 64-packet datagram replay window, and deterministic key zeroization |
| crypto/src/noise\_ik.rs | \#\!\[no\_std\], \#\!\[forbid(unsafe\_code)\] | Noise\_IKpsk2\_25519\_ChaChaBLAKE3\_BLAKE3 1-RTT mutual handshake state machines (InitiatorHandshake, ResponderHandshake) |
| port/src/wire\_aead.rs | \#\!\[no\_std\], \#\!\[forbid(unsafe\_code)\] | \#\[repr(C)\] (align \== 1\) wire headers (MeshRouteHeader, AeadHeader, StatefulHandle, StatelessCap), msize bounds checks, and disambiguated sentinels |
| port/src/wire\_tlv.rs | \#\!\[no\_std\], \#\!\[forbid(unsafe\_code)\] | 8-byte aligned TLV encoder/decoder with mandatory (0..=7) vs. skippable advisory (8..=15) masks and relative nanosecond hop budgets |
| port/src/mesh\_mux.rs | \#\!\[no\_std\], \#\!\[forbid(unsafe\_code)\] | Two-stage Header/Payload MAC verification, conditional 4 KB page-counter encryption (1 \+ 64i), coordinated multi-lane re-keying, and per-client lease fencing |
| sys/src/cmd/factotum/src/rpc.rs | libstd\_r9 (std), \#\!\[forbid(unsafe\_code)\] | KeyRing management, \!-prefixed private attribute sanitization, /dev/random ephemeral seeding, and Noise\_IKpsk2 RPC session state machine |
| sys/src/cmd/factotum/src/main.rs | libstd\_r9 (std), \#\!\[forbid(unsafe\_code)\] in server \+ 2-call pal FFI shim | Hardens process (noswap, private, RFNOLEGACY), opens \`\# |
| port/src/devmnt.rs | \#\!\[no\_std\], \#\!\[forbid(unsafe\_code)\] | Client-side bootstrap (H\_0) and in-band NOTAG \+ AFID\_REKEY re-key (H\_{g+1}) driver over /mnt/factotum/rpc |
| port/src/exportfs.rs | \#\!\[no\_std\], \#\!\[forbid(unsafe\_code)\] | Server-side Responder Noise\_IKpsk2 driver, legacy gateway delegation, VFS/slab dispatcher, and automatic Metadata vs. BulkPage read routing |
| ds/src/aead\_pager.rs | \#\!\[no\_std\], \#\!\[forbid(unsafe\_code)\] | SMP-safe CAS SealedPageTicket state machine (EMPTY \-\> SEALED \-\> DECRYPTING \-\> RESIDENT) and epoch-quiescent retiring-generation drain |
| port/src/pager\_bridge.rs \+ {x86\_64,aarch64}/src/aead\_fault.rs | \#\!\[forbid(unsafe\_code)\] bridge \+ audited arch asm (UNSAFE-AUDIT.md) | Zero-copy BulkPage stage-in (decrypt\_inline \= false), lazy \#PF ChaCha20 page decryption, cache-hot L1 \+ non-temporal stores, and SIMD register scrubbing |

## **2\. End-to-End Handshake & Wire Choreography**

`Client Kernel (devmnt)        Client factotum (/mnt/factotum/rpc)        Server Kernel (exportfs) + Server factotum`  
`──────────────────────        ───────────────────────────────────        ──────────────────────────────────────────`  
`1. Open /mnt/factotum/rpc ──► write("start proto=noise_ik role=client dom=mesh node=<hex>")`  
                              `◄── read() == "ok"`

`2. Tversion("9P2000.aead") ────────────────────────────────────────────► Rversion("9P2000.aead", epoch[2])`  
   `Tauth(afid, uname, aname) ──────────────────────────────────────────► Rauth(aqid)   [starts server factotum rpc]`

`3.                            ◄── read() == "write <144B Msg1>"`  
   `Twrite(afid, 0, Msg1) ──────────────────────────────────────────────► Server factotum verifies es, s, ss`  
   `◄──────────────────────────────────────────────────── Rwrite(144)     and mints 32B EXT_CAP_TOKEN`

`4. Tread(afid, 0, 112) ────────────────────────────────────────────────► Server factotum emits <112B Msg2>`  
   `◄──────────────────────────────────────────────── Rread(112B Msg2)`  
   `write("write <Msg2>") ───► Verifies ee, se, psk; splits S_session`  
                              `◄── read() == "done <S_session_32B><cap_token_32B><peer_id_16B>" (85B)`

`5. Both endpoints finalize BLAKE3 transcript H_0 over plain Tversion..Rread (or standard-form P9 frames chained`  
   `after H_g on re-key), bootstrap MeshSessionMux across Control/Metadata/BulkPage, scrub RPC buffers, and run!`

## **3\. Per-Lane Key Schedule & Anti-Replay (crypto/src/lane.rs)**

`#![no_std]`  
`#![forbid(unsafe_code)]`

`pub const HDR_MAC_DOMAIN: &[u8]       = b"r9 hdr mac";`  
`pub const PKT_MAC_DOMAIN: &[u8]       = b"r9 pkt mac";`  
`pub const REKEY_ACK_DOMAIN: &[u8]     = b"r9 rekey ack";`  
`pub const STATELESS_CAP_DOMAIN: &[u8] = b"r9 stateless cap";`

`/// Logical transport lanes isolating control traffic, metadata walks, and 4KB pager frames.`  
`#[repr(u8)]`  
`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub enum MeshLane {`  
    `Control  = 0, // P0: Tversion, Tauth, Trekey/Rrekey, Tflush, Tlease_revoke (unpadded)`  
    `Metadata = 1, // P1: Twalk, Topen, Tstat, Tclunk, Tcompound (unpadded, multi-slot)`  
    `BulkPage = 2, // P2: 4KB-aligned Twrite, Rread, Tstream, Rstream (pager DMA path)`  
`}`

`impl MeshLane {`  
    `pub const COUNT: usize = 3;`  
    `pub const ALL: [Self; Self::COUNT] = [Self::Control, Self::Metadata, Self::BulkPage];`

    `pub const fn from_u8(v: u8) -> Option<Self> {`  
        `match v {`  
            `0 => Some(Self::Control),`  
            `1 => Some(Self::Metadata),`  
            `2 => Some(Self::BulkPage),`  
            `_ => None,`  
        `}`  
    `}`  
`}`

`#[repr(u8)]`  
`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub enum Direction {`  
    `ClientToServer = 0x01,`  
    `ServerToClient = 0x02,`  
`}`

`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub enum TransportSemantics {`  
    ``/// Strict `seq == expected` check for reliable stream transports (TCP, VirtIO-vsock).``  
    `ReliableOrdered,`  
    `/// 64-packet sliding bitmap accepting reordered mesh datagrams.`  
    `DatagramSlidingWindow,`  
`}`

`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub enum ReplayError {`  
    `SequenceExhausted,`  
    `ReplayOrOutOfOrder(u64),`  
`}`

``/// Zeroizing byte array compatible with `#![forbid(unsafe_code)]`.``  
`#[derive(Clone)]`  
`pub struct ScrubBytes<const N: usize>([u8; N]);`

`impl<const N: usize> ScrubBytes<N> {`  
    `pub const fn new(val: [u8; N]) -> Self {`  
        `Self(val)`  
    `}`

    `pub const fn expose(&self) -> &[u8; N] {`  
        `&self.0`  
    `}`

    `pub fn scrub(&mut self) {`  
        `for b in &mut self.0 {`  
            `*b = 0;`  
        `}`  
        `core::hint::black_box(&self.0);`  
    `}`  
`}`

`impl<const N: usize> Drop for ScrubBytes<N> {`  
    `fn drop(&mut self) {`  
        `self.scrub();`  
    `}`  
`}`

``/// Cryptographic backend trait implemented over `crypto/`'s ChaCha20, HKDF-SHA256, and BLAKE3 modules.``  
`pub trait AeadPrimitives {`  
    `fn hkdf_extract(&self, salt: &[u8; 32], ikm: &[u8; 32]) -> ScrubBytes<32>;`  
    `fn hkdf_expand(&self, prk: &[u8; 32], info: &[u8], out: &mut [u8]);`  
    `fn keyed_blake3(&self, key: &[u8; 32], domain: &[u8], data: &[u8]) -> [u8; 32];`  
    `fn unkeyed_blake3_pair(&self, left: &[u8], right: &[u8]) -> [u8; 32];`  
    `fn chacha20_xor(`  
        `&self,`  
        `key: &[u8; 32],`  
        `nonce_12: &[u8; 12],`  
        `initial_block_counter: u32,`  
        `buf: &mut [u8],`  
    `);`  
    `fn ct_eq(&self, a: &[u8], b: &[u8]) -> bool;`  
`}`

`/// 64-packet anti-replay tracker for ordered streams and unordered datagram lanes.`  
`#[derive(Copy, Clone, Debug)]`  
`pub struct ReplayWindow {`  
    `initialized: bool,`  
    `highest_seq: u64,`  
    `bitmap: u64, // Bit 0 = highest_seq, Bit k = highest_seq - k (for k in 0..64)`  
`}`

`impl ReplayWindow {`  
    `pub const fn new() -> Self {`  
        `Self { initialized: false, highest_seq: 0, bitmap: 0 }`  
    `}`

    ``/// Read-only check executed prior to state mutation; `commit` runs after MAC verification.``  
    `pub const fn check(&self, seq: u64, mode: TransportSemantics) -> Result<(), ReplayError> {`  
        `if seq == u64::MAX {`  
            `return Err(ReplayError::SequenceExhausted);`  
        `}`  
        `match mode {`  
            `TransportSemantics::ReliableOrdered => {`  
                `let expected = if self.initialized { self.highest_seq + 1 } else { 0 };`  
                `if seq != expected {`  
                    `return Err(ReplayError::ReplayOrOutOfOrder(seq));`  
                `}`  
                `Ok(())`  
            `}`  
            `TransportSemantics::DatagramSlidingWindow => {`  
                `if !self.initialized || seq > self.highest_seq {`  
                    `return Ok(());`  
                `}`  
                `let delta = self.highest_seq - seq;`  
                `if delta >= 64 || ((self.bitmap >> delta) & 1) != 0 {`  
                    `return Err(ReplayError::ReplayOrOutOfOrder(seq));`  
                `}`  
                `Ok(())`  
            `}`  
        `}`  
    `}`

    `pub fn commit(&mut self, seq: u64) {`  
        `if !self.initialized {`  
            `self.initialized = true;`  
            `self.highest_seq = seq;`  
            `self.bitmap = 1;`  
            `return;`  
        `}`  
        `if seq > self.highest_seq {`  
            `let shift = seq - self.highest_seq;`  
            `self.bitmap = if shift >= 64 { 1 } else { (self.bitmap << shift) | 1 };`  
            `self.highest_seq = seq;`  
        `} else {`  
            `let delta = self.highest_seq - seq;`  
            `self.bitmap |= 1u64 << delta;`  
        `}`  
    `}`  
`}`

`/// Per-(Direction, MeshLane, generation) derived keys preventing cross-lane nonce collisions.`  
`pub struct LaneKeys {`  
    `pub cipher_key: ScrubBytes<32>,`  
    `pub mac_key: ScrubBytes<32>,`  
    `pub nonce_prefix: [u8; 4],`  
`}`

`impl LaneKeys {`  
    `/// HKDF-Expand info layout (19 bytes):`  
    ``/// `"9P2000.aead\0" (12B) || dir (1B) || purpose (1B) || lane (1B) || generation_le (4B)`.``  
    `pub fn derive<C: AeadPrimitives>(`  
        `crypto: &C,`  
        `prk: &[u8; 32],`  
        `dir: Direction,`  
        `lane: MeshLane,`  
        `generation: u32,`  
    `) -> Self {`  
        `let mut info = [0u8; 19];`  
        `info[0..11].copy_from_slice(b"9P2000.aead");`  
        `info[11] = 0x00;`  
        `info[12] = dir as u8;`  
        `info[14] = lane as u8;`  
        `info[15..19].copy_from_slice(&generation.to_le_bytes());`

        `let mut ck = [0u8; 32];`  
        `info[13] = 0x01; // cipher key`  
        `crypto.hkdf_expand(prk, &info, &mut ck);`

        `let mut mk = [0u8; 32];`  
        `info[13] = 0x02; // MAC key`  
        `crypto.hkdf_expand(prk, &info, &mut mk);`

        `let mut np_full = [0u8; 32];`  
        `info[13] = 0x03; // 4-byte ChaCha20 nonce prefix`  
        `crypto.hkdf_expand(prk, &info, &mut np_full);`  
        `let nonce_prefix = [np_full[0], np_full[1], np_full[2], np_full[3]];`  
        `for b in &mut np_full {`  
            `*b = 0;`  
        `}`  
        `core::hint::black_box(&np_full);`

        `Self {`  
            `cipher_key: ScrubBytes::new(ck),`  
            `mac_key: ScrubBytes::new(mk),`  
            `nonce_prefix,`  
        `}`  
    `}`

    `#[inline]`  
    `pub fn build_nonce(&self, seq_nonce: u64) -> [u8; 12] {`  
        `let mut n = [0u8; 12];`  
        `n[0..4].copy_from_slice(&self.nonce_prefix);`  
        `n[4..12].copy_from_slice(&seq_nonce.to_le_bytes());`  
        `n`  
    `}`  
`}`

## **4\. Noise\_IKpsk2 Handshake Core (crypto/src/noise\_ik.rs)**

`#![no_std]`  
`#![forbid(unsafe_code)]`

`use crate::lane::{AeadPrimitives, ScrubBytes};`

`pub const NOISE_PROTOCOL_NAME: &[u8] = b"Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3";`  
`pub const MSG1_LEN: usize = 32 + (32 + 32) + (16 + 32); // 144 bytes`  
`pub const MSG2_LEN: usize = 32 + (48 + 32);             // 112 bytes`

``/// X25519 trait implemented by `crypto/`'s curve25519 backend.``  
`pub trait Dh25519 {`  
    `fn pubkey_from_secret(&self, secret: &[u8; 32]) -> [u8; 32];`  
    ``/// Returns `None` if shared output is the all-zero low-order point.``  
    `fn dh(&self, secret: &[u8; 32], peer_pub: &[u8; 32]) -> Option<ScrubBytes<32>>;`  
`}`

`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub enum NoiseError {`  
    `BufferSizeMismatch,`  
    `LowOrderPoint,`  
    `MacVerificationFailed,`  
    `InvalidStateTransition,`  
    `UnknownResponderKey,`  
`}`

`pub struct HandshakeOutcome {`  
    `pub session_secret: ScrubBytes<32>,`  
    `pub peer_static_pub: [u8; 32],`  
    `pub peer_node_id: [u8; 16],`  
    `pub cap_grant: [u8; 48], // [cap_token(32) || client_id_le(4) || epoch_le(2) || reserved(10)]`  
`}`

`struct SymmetricState {`  
    `ck: ScrubBytes<32>,`  
    `h: [u8; 32],`  
    `k: Option<ScrubBytes<32>>,`  
    `n: u64,`  
`}`

`impl SymmetricState {`  
    `fn initialize<C: AeadPrimitives>(crypto: &C, prologue: &[u8]) -> Self {`  
        `let init_h = crypto.unkeyed_blake3_pair(NOISE_PROTOCOL_NAME, b"");`  
        `let h = crypto.unkeyed_blake3_pair(&init_h, prologue);`  
        `Self {`  
            `ck: ScrubBytes::new(init_h),`  
            `h,`  
            `k: None,`  
            `n: 0,`  
        `}`  
    `}`

    `fn mix_hash<C: AeadPrimitives>(&mut self, crypto: &C, data: &[u8]) {`  
        `self.h = crypto.unkeyed_blake3_pair(&self.h, data);`  
    `}`

    `fn mix_key<C: AeadPrimitives>(&mut self, crypto: &C, ikm: &[u8; 32]) {`  
        `let salt = *self.ck.expose();`  
        `let prk = crypto.hkdf_extract(&salt, ikm);`  
        `let mut next_ck = [0u8; 32];`  
        `let mut next_k = [0u8; 32];`  
        `crypto.hkdf_expand(prk.expose(), b"noise ck", &mut next_ck);`  
        `crypto.hkdf_expand(prk.expose(), b"noise k", &mut next_k);`  
        `self.ck = ScrubBytes::new(next_ck);`  
        `self.k = Some(ScrubBytes::new(next_k));`  
        `self.n = 0;`  
    `}`

    `fn mix_key_and_hash<C: AeadPrimitives>(&mut self, crypto: &C, psk: &[u8; 32]) {`  
        `let salt = *self.ck.expose();`  
        `let prk = crypto.hkdf_extract(&salt, psk);`  
        `let mut next_ck = [0u8; 32];`  
        `let mut temp_h = [0u8; 32];`  
        `let mut next_k = [0u8; 32];`  
        `crypto.hkdf_expand(prk.expose(), b"noise psk ck", &mut next_ck);`  
        `crypto.hkdf_expand(prk.expose(), b"noise psk h", &mut temp_h);`  
        `crypto.hkdf_expand(prk.expose(), b"noise psk k", &mut next_k);`  
        `self.ck = ScrubBytes::new(next_ck);`  
        `self.mix_hash(crypto, &temp_h);`  
        `for b in &mut temp_h {`  
            `*b = 0;`  
        `}`  
        `self.k = Some(ScrubBytes::new(next_k));`  
        `self.n = 0;`  
    `}`

    `fn encrypt_and_hash<C: AeadPrimitives>(`  
        `&mut self,`  
        `crypto: &C,`  
        `plaintext: &[u8],`  
        `out_ct_and_tag: &mut [u8],`  
    `) -> Result<(), NoiseError> {`  
        `let k = self.k.as_ref().ok_or(NoiseError::InvalidStateTransition)?;`  
        `if out_ct_and_tag.len() != plaintext.len() + 32 {`  
            `return Err(NoiseError::BufferSizeMismatch);`  
        `}`  
        `let mut nonce = [0u8; 12];`  
        `nonce[4..12].copy_from_slice(&self.n.to_le_bytes());`

        `let (ct, tag_out) = out_ct_and_tag.split_at_mut(plaintext.len());`  
        `ct.copy_from_slice(plaintext);`  
        `crypto.chacha20_xor(k.expose(), &nonce, 1, ct);`

        `let mut mac_subkey = [0u8; 32];`  
        `crypto.chacha20_xor(k.expose(), &nonce, 0, &mut mac_subkey);`  
        `let aad_plus_ct_digest = crypto.unkeyed_blake3_pair(&self.h, ct);`  
        `let tag = crypto.keyed_blake3(&mac_subkey, b"r9 noise aead", &aad_plus_ct_digest);`  
        `for b in &mut mac_subkey {`  
            `*b = 0;`  
        `}`

        `tag_out.copy_from_slice(&tag);`  
        `self.mix_hash(crypto, out_ct_and_tag);`  
        `self.n += 1;`  
        `Ok(())`  
    `}`

    `fn decrypt_and_hash<C: AeadPrimitives>(`  
        `&mut self,`  
        `crypto: &C,`  
        `ct_and_tag: &[u8],`  
        `out_plain: &mut [u8],`  
    `) -> Result<(), NoiseError> {`  
        `let k = self.k.as_ref().ok_or(NoiseError::InvalidStateTransition)?;`  
        `if ct_and_tag.len() < 32 || out_plain.len() != ct_and_tag.len() - 32 {`  
            `return Err(NoiseError::BufferSizeMismatch);`  
        `}`  
        `let (ct, wire_tag) = ct_and_tag.split_at(out_plain.len());`  
        `let mut nonce = [0u8; 12];`  
        `nonce[4..12].copy_from_slice(&self.n.to_le_bytes());`

        `let mut mac_subkey = [0u8; 32];`  
        `crypto.chacha20_xor(k.expose(), &nonce, 0, &mut mac_subkey);`  
        `let aad_plus_ct_digest = crypto.unkeyed_blake3_pair(&self.h, ct);`  
        `let expected_tag = crypto.keyed_blake3(&mac_subkey, b"r9 noise aead", &aad_plus_ct_digest);`  
        `for b in &mut mac_subkey {`  
            `*b = 0;`  
        `}`

        `if !crypto.ct_eq(&expected_tag, wire_tag) {`  
            `return Err(NoiseError::MacVerificationFailed);`  
        `}`

        `out_plain.copy_from_slice(ct);`  
        `crypto.chacha20_xor(k.expose(), &nonce, 1, out_plain);`  
        `self.mix_hash(crypto, ct_and_tag);`  
        `self.n += 1;`  
        `Ok(())`  
    `}`

    `fn split_session_secret<C: AeadPrimitives>(&mut self, crypto: &C) -> ScrubBytes<32> {`  
        `let mut s_session = [0u8; 32];`  
        `crypto.hkdf_expand(self.ck.expose(), b"9P2000.aead S_session", &mut s_session);`  
        `self.ck.scrub();`  
        `if let Some(ref mut k) = self.k {`  
            `k.scrub();`  
        `}`  
        `ScrubBytes::new(s_session)`  
    `}`  
`}`

`pub fn node_id_from_pubkey<C: AeadPrimitives>(crypto: &C, pubkey: &[u8; 32]) -> [u8; 16] {`  
    `let full = crypto.unkeyed_blake3_pair(b"r9 mesh node id", pubkey);`  
    `let mut id = [0u8; 16];`  
    `id.copy_from_slice(&full[0..16]);`  
    `id`  
`}`

``/// Initiator (`role=client`) state machine for `Noise_IKpsk2`.``  
`pub struct InitiatorHandshake {`  
    `sym: SymmetricState,`  
    `local_static_sec: ScrubBytes<32>,`  
    `local_static_pub: [u8; 32],`  
    `local_ephem_sec: ScrubBytes<32>,`  
    `remote_static_pub: [u8; 32],`  
    `psk: ScrubBytes<32>,`  
    `msg1_sent: bool,`  
`}`

`impl InitiatorHandshake {`  
    `pub fn new<C: AeadPrimitives, D: Dh25519>(`  
        `crypto: &C,`  
        `dh: &D,`  
        `prologue: &[u8],`  
        `local_static_sec: [u8; 32],`  
        `local_ephem_sec: [u8; 32],`  
        `remote_static_pub: [u8; 32],`  
        `psk: [u8; 32],`  
    `) -> Self {`  
        `let mut sym = SymmetricState::initialize(crypto, prologue);`  
        `` sym.mix_hash(crypto, &remote_static_pub); // Pre-message `<- s` ``  
        `let local_static_pub = dh.pubkey_from_secret(&local_static_sec);`  
        `Self {`  
            `sym,`  
            `local_static_sec: ScrubBytes::new(local_static_sec),`  
            `local_static_pub,`  
            `local_ephem_sec: ScrubBytes::new(local_ephem_sec),`  
            `remote_static_pub,`  
            `psk: ScrubBytes::new(psk),`  
            `msg1_sent: false,`  
        `}`  
    `}`

    `pub fn write_msg1<C: AeadPrimitives, D: Dh25519>(`  
        `&mut self,`  
        `crypto: &C,`  
        `dh: &D,`  
        `client_meta: &[u8; 16],`  
        `out: &mut [u8; MSG1_LEN],`  
    `) -> Result<(), NoiseError> {`  
        `if self.msg1_sent {`  
            `return Err(NoiseError::InvalidStateTransition);`  
        `}`  
        `let ephem_pub = dh.pubkey_from_secret(self.local_ephem_sec.expose());`  
        `out[0..32].copy_from_slice(&ephem_pub);`  
        `self.sym.mix_hash(crypto, &ephem_pub);`

        `let es = dh`  
            `.dh(self.local_ephem_sec.expose(), &self.remote_static_pub)`  
            `.ok_or(NoiseError::LowOrderPoint)?;`  
        `self.sym.mix_key(crypto, es.expose());`

        `self.sym.encrypt_and_hash(crypto, &self.local_static_pub, &mut out[32..96])?;`

        `let ss = dh`  
            `.dh(self.local_static_sec.expose(), &self.remote_static_pub)`  
            `.ok_or(NoiseError::LowOrderPoint)?;`  
        `self.sym.mix_key(crypto, ss.expose());`

        `self.sym.encrypt_and_hash(crypto, client_meta, &mut out[96..144])?;`  
        `self.msg1_sent = true;`  
        `Ok(())`  
    `}`

    `pub fn read_msg2<C: AeadPrimitives, D: Dh25519>(`  
        `mut self,`  
        `crypto: &C,`  
        `dh: &D,`  
        `msg2: &[u8; MSG2_LEN],`  
    `) -> Result<HandshakeOutcome, NoiseError> {`  
        `if !self.msg1_sent {`  
            `return Err(NoiseError::InvalidStateTransition);`  
        `}`  
        `let mut peer_ephem_pub = [0u8; 32];`  
        `peer_ephem_pub.copy_from_slice(&msg2[0..32]);`  
        `self.sym.mix_hash(crypto, &peer_ephem_pub);`

        `let ee = dh`  
            `.dh(self.local_ephem_sec.expose(), &peer_ephem_pub)`  
            `.ok_or(NoiseError::LowOrderPoint)?;`  
        `self.sym.mix_key(crypto, ee.expose());`

        `let se = dh`  
            `.dh(self.local_static_sec.expose(), &peer_ephem_pub)`  
            `.ok_or(NoiseError::LowOrderPoint)?;`  
        `self.sym.mix_key(crypto, se.expose());`

        `self.sym.mix_key_and_hash(crypto, self.psk.expose());`

        `let mut cap_grant = [0u8; 48];`  
        `self.sym.decrypt_and_hash(crypto, &msg2[32..112], &mut cap_grant)?;`

        `self.local_ephem_sec.scrub();`  
        `let session_secret = self.sym.split_session_secret(crypto);`  
        `let peer_node_id = node_id_from_pubkey(crypto, &self.remote_static_pub);`

        `Ok(HandshakeOutcome {`  
            `session_secret,`  
            `peer_static_pub: self.remote_static_pub,`  
            `peer_node_id,`  
            `cap_grant,`  
        `})`  
    `}`  
`}`

``/// Responder (`role=server`) state machine for `Noise_IKpsk2`.``  
`pub struct ResponderHandshake {`  
    `sym: SymmetricState,`  
    `local_static_sec: ScrubBytes<32>,`  
    `local_ephem_sec: ScrubBytes<32>,`  
    `psk: ScrubBytes<32>,`  
    `peer_ephem_pub: Option<[u8; 32]>,`  
    `peer_static_pub: Option<[u8; 32]>,`  
`}`

`impl ResponderHandshake {`  
    `pub fn new<C: AeadPrimitives, D: Dh25519>(`  
        `crypto: &C,`  
        `dh: &D,`  
        `prologue: &[u8],`  
        `local_static_sec: [u8; 32],`  
        `local_ephem_sec: [u8; 32],`  
        `psk: [u8; 32],`  
    `) -> Self {`  
        `let mut sym = SymmetricState::initialize(crypto, prologue);`  
        `let local_static_pub = dh.pubkey_from_secret(&local_static_sec);`  
        `sym.mix_hash(crypto, &local_static_pub);`  
        `Self {`  
            `sym,`  
            `local_static_sec: ScrubBytes::new(local_static_sec),`  
            `local_ephem_sec: ScrubBytes::new(local_ephem_sec),`  
            `psk: ScrubBytes::new(psk),`  
            `peer_ephem_pub: None,`  
            `peer_static_pub: None,`  
        `}`  
    `}`

    `pub fn read_msg1<C: AeadPrimitives, D: Dh25519>(`  
        `&mut self,`  
        `crypto: &C,`  
        `dh: &D,`  
        `msg1: &[u8; MSG1_LEN],`  
    `) -> Result<([u8; 32], [u8; 16]), NoiseError> {`  
        `if self.peer_static_pub.is_some() {`  
            `return Err(NoiseError::InvalidStateTransition);`  
        `}`  
        `let mut re = [0u8; 32];`  
        `re.copy_from_slice(&msg1[0..32]);`  
        `self.sym.mix_hash(crypto, &re);`

        `let es = dh`  
            `.dh(self.local_static_sec.expose(), &re)`  
            `.ok_or(NoiseError::LowOrderPoint)?;`  
        `self.sym.mix_key(crypto, es.expose());`

        `let mut rs = [0u8; 32];`  
        `self.sym.decrypt_and_hash(crypto, &msg1[32..96], &mut rs)?;`

        `let ss = dh`  
            `.dh(self.local_static_sec.expose(), &rs)`  
            `.ok_or(NoiseError::LowOrderPoint)?;`  
        `self.sym.mix_key(crypto, ss.expose());`

        `let mut client_meta = [0u8; 16];`  
        `self.sym.decrypt_and_hash(crypto, &msg1[96..144], &mut client_meta)?;`

        `self.peer_ephem_pub = Some(re);`  
        `self.peer_static_pub = Some(rs);`  
        `Ok((rs, client_meta))`  
    `}`

    `pub fn write_msg2<C: AeadPrimitives, D: Dh25519>(`  
        `mut self,`  
        `crypto: &C,`  
        `dh: &D,`  
        `cap_grant: &[u8; 48],`  
        `out: &mut [u8; MSG2_LEN],`  
    `) -> Result<HandshakeOutcome, NoiseError> {`  
        `let re = self.peer_ephem_pub.ok_or(NoiseError::InvalidStateTransition)?;`  
        `let rs = self.peer_static_pub.ok_or(NoiseError::InvalidStateTransition)?;`

        `let ephem_pub = dh.pubkey_from_secret(self.local_ephem_sec.expose());`  
        `out[0..32].copy_from_slice(&ephem_pub);`  
        `self.sym.mix_hash(crypto, &ephem_pub);`

        `let ee = dh`  
            `.dh(self.local_ephem_sec.expose(), &re)`  
            `.ok_or(NoiseError::LowOrderPoint)?;`  
        `self.sym.mix_key(crypto, ee.expose());`

        `let se = dh`  
            `.dh(self.local_static_sec.expose(), &rs)`  
            `.ok_or(NoiseError::LowOrderPoint)?;`  
        `self.sym.mix_key(crypto, se.expose());`

        `self.sym.mix_key_and_hash(crypto, self.psk.expose());`

        `self.sym.encrypt_and_hash(crypto, cap_grant, &mut out[32..112])?;`

        `self.local_ephem_sec.scrub();`  
        `let session_secret = self.sym.split_session_secret(crypto);`  
        `let peer_node_id = node_id_from_pubkey(crypto, &rs);`

        `Ok(HandshakeOutcome {`  
            `session_secret,`  
            `peer_static_pub: rs,`  
            `peer_node_id,`  
            `cap_grant: *cap_grant,`  
        `})`  
    `}`  
`}`

## **5\. Wire Envelopes, Handles & Sentinels (port/src/wire\_aead.rs)**

`#![no_std]`  
`#![forbid(unsafe_code)]`

`use crypto::lane::{AeadPrimitives, MeshLane, ReplayError, STATELESS_CAP_DOMAIN};`

`pub const MAX_MSIZE_CEILING: u32 = 16 * 1024 * 1024;`  
`pub const PAGE_SIZE: usize = 4096;`

`pub const AEAD_HEADER_LEN: usize = 28;`  
`pub const HEADER_MAC_LEN: usize = 16;`  
`pub const PAYLOAD_MAC_LEN: usize = 32;`  
`pub const MESH_ROUTE_HDR_LEN: usize = 40;`  
`pub const STATELESS_CAP_LEN: usize = 36;`

`// --- Disambiguated FID & Tag Sentinels ---`  
`pub const AFID_REKEY: u32  = 0xFFFF_FFFD; // Reserved in-band re-key auth handle`  
`pub const FID_CURRENT: u32 = 0xFFFF_FFFE; // Tcompound active handle register`  
`pub const NOFID: u32       = 0xFFFF_FFFF; // Standard 9P unauthenticated / null fid`

`pub const NOTAG: u16          = 0xFFFF; // Tversion, Trekey/Rrekey, in-band re-key`  
`pub const SERVER_TAG_BIT: u16 = 0x8000; // 0x8000..=0xFFFE reserved for server callbacks`

`#[inline]`  
`pub const fn is_client_tag(tag: u16) -> bool {`  
    `tag != 0 && (tag & SERVER_TAG_BIT) == 0`  
`}`

`#[inline]`  
`pub const fn is_server_callback_tag(tag: u16) -> bool {`  
    `(tag & SERVER_TAG_BIT) != 0 && tag != NOTAG`  
`}`

``/// Authenticated flags stored at byte offset 7 of `AeadHeader`.``  
`#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]`  
`pub struct FrameFlags(pub u8);`

`impl FrameFlags {`  
    `pub const PAGE_ALIGNED: u8   = 1 << 0;`  
    `pub const HAS_PAYLOAD: u8    = 1 << 1;`  
    `pub const SOFT_MOUNT: u8     = 1 << 2;`  
    `pub const REKEY_EXCHANGE: u8 = 1 << 3;`

    `const KNOWN_BITS: u8 =`  
        `Self::PAGE_ALIGNED | Self::HAS_PAYLOAD | Self::SOFT_MOUNT | Self::REKEY_EXCHANGE;`

    `pub const fn validate(self) -> Result<Self, WireError> {`  
        `if (self.0 & !Self::KNOWN_BITS) != 0 {`  
            `return Err(WireError::InvalidFrameFlags(self.0));`  
        `}`  
        `if (self.0 & Self::PAGE_ALIGNED) != 0 && (self.0 & Self::HAS_PAYLOAD) == 0 {`  
            `return Err(WireError::InvalidFrameFlags(self.0));`  
        `}`  
        `Ok(self)`  
    `}`

    `pub const fn is_page_aligned(self) -> bool { (self.0 & Self::PAGE_ALIGNED) != 0 }`  
    `pub const fn has_payload(self) -> bool     { (self.0 & Self::HAS_PAYLOAD) != 0 }`  
`}`

`/// 9P2000.aead Opcodes (opcode 106 rejected as illegal).`  
`#[repr(u8)]`  
`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub enum Opcode {`  
    `Tversion = 100, Rversion = 101,`  
    `Tauth = 102,    Rauth = 103,`  
    `Tattach = 104,  Rattach = 105,`  
    `Rerror = 107,`  
    `Tflush = 108,   Rflush = 109,`  
    `Twalk = 110,    Rwalk = 111,`  
    `Topen = 112,    Ropen = 113,`  
    `Tcreate = 114,  Rcreate = 115,`  
    `Tread = 116,    Rread = 117,`  
    `Twrite = 118,   Rwrite = 119,`  
    `Tclunk = 120,   Rclunk = 121,`  
    `Tremove = 122,  Rremove = 123,`  
    `Tstat = 124,    Rstat = 125,`  
    `Twstat = 126,   Rwstat = 127,`  
    `Tcompound = 130,    Rcompound = 131,`  
    `Tstream = 132,      Rstream = 133,`  
    `TleaseRevoke = 134, RleaseAck = 135,`  
    `Treclaim = 136,     Rreclaim = 137,`  
    `Trekey = 138,       Rrekey = 139,`  
`}`

`impl Opcode {`  
    `pub const fn from_u8(v: u8) -> Result<Self, WireError> {`  
        `match v {`  
            `100 => Ok(Self::Tversion),     101 => Ok(Self::Rversion),`  
            `102 => Ok(Self::Tauth),        103 => Ok(Self::Rauth),`  
            `104 => Ok(Self::Tattach),      105 => Ok(Self::Rattach),`  
            `107 => Ok(Self::Rerror),`  
            `108 => Ok(Self::Tflush),       109 => Ok(Self::Rflush),`  
            `110 => Ok(Self::Twalk),        111 => Ok(Self::Rwalk),`  
            `112 => Ok(Self::Topen),        113 => Ok(Self::Ropen),`  
            `114 => Ok(Self::Tcreate),      115 => Ok(Self::Rcreate),`  
            `116 => Ok(Self::Tread),        117 => Ok(Self::Rread),`  
            `118 => Ok(Self::Twrite),       119 => Ok(Self::Rwrite),`  
            `120 => Ok(Self::Tclunk),       121 => Ok(Self::Rclunk),`  
            `122 => Ok(Self::Tremove),      123 => Ok(Self::Rremove),`  
            `124 => Ok(Self::Tstat),        125 => Ok(Self::Rstat),`  
            `126 => Ok(Self::Twstat),       127 => Ok(Self::Rwstat),`  
            `130 => Ok(Self::Tcompound),    131 => Ok(Self::Rcompound),`  
            `132 => Ok(Self::Tstream),      133 => Ok(Self::Rstream),`  
            `134 => Ok(Self::TleaseRevoke), 135 => Ok(Self::RleaseAck),`  
            `136 => Ok(Self::Treclaim),     137 => Ok(Self::Rreclaim),`  
            `138 => Ok(Self::Trekey),       139 => Ok(Self::Rrekey),`  
            `_ => Err(WireError::InvalidOpcode(v)),`  
        `}`  
    `}`  
`}`

`/// 40-byte outer routing shim inspected by untrusted multi-hop mesh relays.`  
`#[repr(C)]`  
`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub struct MeshRouteHeader {`  
    `pub dst_node: [u8; 16],      // 0..16: BLAKE3_128(server static pubkey)`  
    `pub src_node: [u8; 16],      // 16..32: BLAKE3_128(client static pubkey)`  
    `pub payload_len_le: [u8; 4], // 32..36: Enclosed 9P2000.aead frame byte length`  
    `pub path_epoch_le: [u8; 2],  // 36..38: Route / key-generation hint`  
    `pub lane: u8,                // 38: MeshLane (0..=2)`  
    `pub hop_limit: u8,           // 39: Decremented per hop; dropped at 0`  
`}`

`const _: () = assert!(core::mem::size_of::<MeshRouteHeader>() == MESH_ROUTE_HDR_LEN);`  
`const _: () = assert!(core::mem::align_of::<MeshRouteHeader>() == 1);`

`impl MeshRouteHeader {`  
    `pub fn to_bytes(&self) -> [u8; MESH_ROUTE_HDR_LEN] {`  
        `let mut out = [0u8; MESH_ROUTE_HDR_LEN];`  
        `out[0..16].copy_from_slice(&self.dst_node);`  
        `out[16..32].copy_from_slice(&self.src_node);`  
        `out[32..36].copy_from_slice(&self.payload_len_le);`  
        `out[36..38].copy_from_slice(&self.path_epoch_le);`  
        `out[38] = self.lane;`  
        `out[39] = self.hop_limit;`  
        `out`  
    `}`

    `pub fn from_bytes(buf: &[u8]) -> Result<Self, WireError> {`  
        `if buf.len() < MESH_ROUTE_HDR_LEN {`  
            `return Err(WireError::Truncated);`  
        `}`  
        `let _ = MeshLane::from_u8(buf[38]).ok_or(WireError::InvalidLane(buf[38]))?;`  
        `if buf[39] == 0 {`  
            `return Err(WireError::HopLimitExceeded);`  
        `}`  
        `let mut dst_node = [0u8; 16];`  
        `let mut src_node = [0u8; 16];`  
        `let mut payload_len_le = [0u8; 4];`  
        `let mut path_epoch_le = [0u8; 2];`  
        `dst_node.copy_from_slice(&buf[0..16]);`  
        `src_node.copy_from_slice(&buf[16..32]);`  
        `payload_len_le.copy_from_slice(&buf[32..36]);`  
        `path_epoch_le.copy_from_slice(&buf[36..38]);`  
        `Ok(Self {`  
            `dst_node,`  
            `src_node,`  
            `payload_len_le,`  
            `path_epoch_le,`  
            `lane: buf[38],`  
            `hop_limit: buf[39],`  
        `})`  
    `}`  
`}`

``/// 28-byte base wire envelope (`align == 1`):``  
`///   [0..28]                 AeadHeader`  
`///   [28..28 + ext_len]      8-byte aligned ExtTLVs`  
`///   [28 + ext_len .. +16]   16-byte Keyed BLAKE3 Header MAC`  
`///   [optional]              Ciphertext + 32-byte Keyed BLAKE3 Payload MAC`  
`#[repr(C)]`  
`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub struct AeadHeader {`  
    `pub size_le: [u8; 4],       // 0..4`  
    `pub msg_type: u8,           // 4`  
    `pub tag_le: [u8; 2],        // 5..7`  
    `pub flags: u8,              // 7: FrameFlags`  
    `pub fid_handle: [u8; 8],    // 8..16: Server StatefulHandle or [0; 8]`  
    `pub seq_nonce_le: [u8; 8],  // 16..24: Per-(direction, lane) sequence counter`  
    `pub ext_mask_le: [u8; 2],   // 24..26: Mandatory (0..7) + Advisory (8..15) TLV bits`  
    `pub ext_len_le: [u8; 2],    // 26..28: Byte length of ExtTLVs (multiple of 8)`  
`}`

`const _: () = assert!(core::mem::size_of::<AeadHeader>() == AEAD_HEADER_LEN);`  
`const _: () = assert!(core::mem::align_of::<AeadHeader>() == 1);`

`impl AeadHeader {`  
    `#[allow(clippy::too_many_arguments)]`  
    `pub fn new(`  
        `size: u32,`  
        `opcode: Opcode,`  
        `tag: u16,`  
        `flags: FrameFlags,`  
        `fid_handle: [u8; 8],`  
        `seq_nonce: u64,`  
        `ext_mask: u16,`  
        `ext_len: u16,`  
    `) -> Self {`  
        `Self {`  
            `size_le: size.to_le_bytes(),`  
            `msg_type: opcode as u8,`  
            `tag_le: tag.to_le_bytes(),`  
            `flags: flags.0,`  
            `fid_handle,`  
            `seq_nonce_le: seq_nonce.to_le_bytes(),`  
            `ext_mask_le: ext_mask.to_le_bytes(),`  
            `ext_len_le: ext_len.to_le_bytes(),`  
        `}`  
    `}`

    `pub fn size(&self) -> u32      { u32::from_le_bytes(self.size_le) }`  
    `pub fn tag(&self) -> u16       { u16::from_le_bytes(self.tag_le) }`  
    `pub fn seq_nonce(&self) -> u64 { u64::from_le_bytes(self.seq_nonce_le) }`  
    `pub fn ext_mask(&self) -> u16  { u16::from_le_bytes(self.ext_mask_le) }`  
    `pub fn ext_len(&self) -> u16   { u16::from_le_bytes(self.ext_len_le) }`

    `pub fn to_bytes(&self) -> [u8; AEAD_HEADER_LEN] {`  
        `let mut out = [0u8; AEAD_HEADER_LEN];`  
        `out[0..4].copy_from_slice(&self.size_le);`  
        `out[4] = self.msg_type;`  
        `out[5..7].copy_from_slice(&self.tag_le);`  
        `out[7] = self.flags;`  
        `out[8..16].copy_from_slice(&self.fid_handle);`  
        `out[16..24].copy_from_slice(&self.seq_nonce_le);`  
        `out[24..26].copy_from_slice(&self.ext_mask_le);`  
        `out[26..28].copy_from_slice(&self.ext_len_le);`  
        `out`  
    `}`

    `/// Pre-allocation structural check run prior to staging DMA BackingStore frames.`  
    `pub fn decode_bounded(buf: &[u8], negotiated_msize: u32) -> Result<Self, WireError> {`  
        `if buf.len() < AEAD_HEADER_LEN {`  
            `return Err(WireError::Truncated);`  
        `}`  
        `let mut hdr = Self {`  
            `size_le: [buf[0], buf[1], buf[2], buf[3]],`  
            `msg_type: buf[4],`  
            `tag_le: [buf[5], buf[6]],`  
            `flags: buf[7],`  
            `fid_handle: [0u8; 8],`  
            `seq_nonce_le: [0u8; 8],`  
            `ext_mask_le: [buf[24], buf[25]],`  
            `ext_len_le: [buf[26], buf[27]],`  
        `};`  
        `hdr.fid_handle.copy_from_slice(&buf[8..16]);`  
        `hdr.seq_nonce_le.copy_from_slice(&buf[16..24]);`

        `let total_size = hdr.size();`  
        `let cap = negotiated_msize.min(MAX_MSIZE_CEILING);`  
        `let ext_len = hdr.ext_len() as usize;`

        `if (ext_len & 0x7) != 0 {`  
            `return Err(WireError::UnalignedTlvBlock(hdr.ext_len()));`  
        `}`  
        `if (hdr.ext_mask() == 0) != (ext_len == 0) {`  
            `return Err(WireError::ExtMaskLengthMismatch);`  
        `}`

        `let flags = FrameFlags(hdr.flags).validate()?;`  
        `let min_len = AEAD_HEADER_LEN`  
            `+ ext_len`  
            `+ HEADER_MAC_LEN`  
            `+ if flags.has_payload() { PAYLOAD_MAC_LEN } else { 0 };`

        `if (total_size as usize) < min_len || total_size > cap {`  
            `return Err(WireError::InvalidSize { size: total_size, max: cap });`  
        `}`  
        `let _ = Opcode::from_u8(hdr.msg_type)?;`  
        `Ok(hdr)`  
    `}`  
`}`

``/// Server-assigned 8-byte generational slab handle (`ds/src/slab.rs` + `port/src/fid.rs`).``  
`#[repr(C)]`  
`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub struct StatefulHandle {`  
    `pub slot_idx: u16, // 0..2`  
    `pub gen: u16,      // 2..4: Non-zero seqlock generation (1..=65535)`  
    `pub shard_id: u8,  // 4`  
    `pub flags: u8,     // 5`  
    `pub epoch: u16,    // 6..8`  
`}`

`const _: () = assert!(core::mem::size_of::<StatefulHandle>() == 8);`

`impl StatefulHandle {`  
    `pub fn to_wire(&self) -> [u8; 8] {`  
        `let mut b = [0u8; 8];`  
        `b[0..2].copy_from_slice(&self.slot_idx.to_le_bytes());`  
        `b[2..4].copy_from_slice(&self.gen.to_le_bytes());`  
        `b[4] = self.shard_id;`  
        `b[5] = self.flags;`  
        `b[6..8].copy_from_slice(&self.epoch.to_le_bytes());`  
        `b`  
    `}`

    `pub fn from_wire(b: [u8; 8]) -> Result<Self, WireError> {`  
        `let gen = u16::from_le_bytes([b[2], b[3]]);`  
        `if gen == 0 {`  
            `return Err(WireError::ZeroHandleGeneration);`  
        `}`  
        `Ok(Self {`  
            `slot_idx: u16::from_le_bytes([b[0], b[1]]),`  
            `gen,`  
            `shard_id: b[4],`  
            `flags: b[5],`  
            `epoch: u16::from_le_bytes([b[6], b[7]]),`  
        `})`  
    `}`  
`}`

``/// 36-byte stateless capability carried inside `EXT_STATELESS_CAP` (4B TLV header + 36B = 40B exact).``  
`#[repr(C)]`  
`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub struct StatelessCap {`  
    `pub qid_path_le: [u8; 8],     // 0..8`  
    `pub qid_vers_le: [u8; 4],     // 8..12`  
    `pub qid_type: u8,             // 12`  
    `pub mode: u8,                 // 13`  
    `pub epoch_le: [u8; 2],        // 14..16`  
    `pub authority_id_le: [u8; 4], // 16..20: Volume / authority scope identifier`  
    `pub mac_tag: [u8; 16],        // 20..36: 128-bit truncated Keyed BLAKE3 tag`  
`}`

`const _: () = assert!(core::mem::size_of::<StatelessCap>() == STATELESS_CAP_LEN);`  
`const _: () = assert!(core::mem::align_of::<StatelessCap>() == 1);`

`impl StatelessCap {`  
    `pub fn mac_input_bytes(&self) -> [u8; 20] {`  
        `let mut out = [0u8; 20];`  
        `out[0..8].copy_from_slice(&self.qid_path_le);`  
        `out[8..12].copy_from_slice(&self.qid_vers_le);`  
        `out[12] = self.qid_type;`  
        `out[13] = self.mode;`  
        `out[14..16].copy_from_slice(&self.epoch_le);`  
        `out[16..20].copy_from_slice(&self.authority_id_le);`  
        `out`  
    `}`

    `pub fn verify<C: AeadPrimitives>(`  
        `&self,`  
        `crypto: &C,`  
        `volume_secret: &[u8; 32],`  
        `min_epoch: u16,`  
    `) -> bool {`  
        `let cap_epoch = u16::from_le_bytes(self.epoch_le);`  
        `if cap_epoch < min_epoch {`  
            `return false;`  
        `}`  
        `let full_tag = crypto.keyed_blake3(`  
            `volume_secret,`  
            `STATELESS_CAP_DOMAIN,`  
            `&self.mac_input_bytes(),`  
        `);`  
        `crypto.ct_eq(&full_tag[0..16], &self.mac_tag)`  
    `}`

    `pub fn to_wire(&self) -> [u8; STATELESS_CAP_LEN] {`  
        `let mut out = [0u8; STATELESS_CAP_LEN];`  
        `out[0..20].copy_from_slice(&self.mac_input_bytes());`  
        `out[20..36].copy_from_slice(&self.mac_tag);`  
        `out`  
    `}`

    `pub fn from_wire(buf: &[u8]) -> Result<Self, WireError> {`  
        `if buf.len() != STATELESS_CAP_LEN {`  
            `return Err(WireError::InvalidTlvValueLen);`  
        `}`  
        `let mut cap = Self {`  
            `qid_path_le: [0; 8],`  
            `qid_vers_le: [0; 4],`  
            `qid_type: buf[12],`  
            `mode: buf[13],`  
            `epoch_le: [buf[14], buf[15]],`  
            `authority_id_le: [0; 4],`  
            `mac_tag: [0; 16],`  
        `};`  
        `cap.qid_path_le.copy_from_slice(&buf[0..8]);`  
        `cap.qid_vers_le.copy_from_slice(&buf[8..12]);`  
        `cap.authority_id_le.copy_from_slice(&buf[16..20]);`  
        `cap.mac_tag.copy_from_slice(&buf[20..36]);`  
        `Ok(cap)`  
    `}`  
`}`

``/// 12-byte `Twrite` parameter block encrypted at ChaCha20 block counter 0.``  
`#[repr(C)]`  
`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub struct WriteParamBlock {`  
    `pub offset_le: [u8; 8],`  
    `pub count_le: [u8; 4],`  
`}`

`const _: () = assert!(core::mem::size_of::<WriteParamBlock>() == 12);`

`/// Bidirectional streaming parameter block encrypted at ChaCha20 block counter 0.`  
`#[repr(C)]`  
`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub struct StreamParamBlock {`  
    `pub stream_id_le: [u8; 4],    // 0..4`  
    `pub offset_le: [u8; 8],       // 4..12`  
    `pub count_le: [u8; 4],        // 12..16`  
    `pub stream_flags_le: [u8; 2], // 16..18: OPEN_READ=1, OPEN_WRITE=2, DATA=4, CREDIT=8, FIN=16`  
    `pub reserved: [u8; 2],        // 18..20: Zero`  
`}`

`const _: () = assert!(core::mem::size_of::<StreamParamBlock>() == 20);`

`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub enum WireError {`  
    `Truncated,`  
    `BufferTooSmall,`  
    `HopLimitExceeded,`  
    `InvalidLane(u8),`  
    `InvalidOpcode(u8),`  
    `InvalidFrameFlags(u8),`  
    `InvalidSize { size: u32, max: u32 },`  
    `InvalidParamBlockLen(usize),`  
    `UnalignedPayloadPages(usize),`  
    `UnalignedTlvBlock(u16),`  
    `ExtMaskLengthMismatch,`  
    `ZeroHandleGeneration,`  
    `ConflictingHandleEncoding,`  
    `UnknownMandatoryExtension(u16),`  
    `NonAscendingOrDuplicateTlv(u8),`  
    `NonZeroReservedOrPadding,`  
    `InvalidTlvValueLen,`  
    `InvalidVolatilityByte(u8),`  
    `DeadlineExpired,`  
    `HeaderMacMismatch,`  
    `PayloadMacMismatch,`  
    `Replay(ReplayError),`  
    `UnexpectedRekeyMessage,`  
`}`

`impl From<ReplayError> for WireError {`  
    `fn from(e: ReplayError) -> Self {`  
        `Self::Replay(e)`  
    `}`  
`}`

## **6\. Forward-Compatible 8-Byte Aligned TLV Codec (port/src/wire\_tlv.rs)**

`#![no_std]`  
`#![forbid(unsafe_code)]`

`use crate::wire_aead::{StatelessCap, WireError, STATELESS_CAP_LEN};`

`pub const EXT_DEADLINE: u16       = 1 << 0; // len = 8  (record = 16B)`  
`pub const EXT_CAP_TOKEN: u16      = 1 << 1; // len = 32 (record = 40B)`  
`pub const EXT_QID_VOLATILITY: u16 = 1 << 2; // len = 10 (record = 16B)`  
`pub const EXT_STREAM_PRIO: u16    = 1 << 3; // len = 4  (record = 8B)`  
`pub const EXT_OBINARY: u16        = 1 << 4; // len = 0  (record = 8B)`  
`pub const EXT_STATELESS_CAP: u16  = 1 << 5; // len = 36 (record = 40B)`

`pub const KNOWN_MANDATORY_MASK: u16 = 0x003F;`  
`pub const MANDATORY_ZONE_MASK: u16  = 0x00FF;`  
`pub const ADVISORY_ZONE_MASK: u16   = 0xFF00;`

`#[repr(u8)]`  
`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub enum VolatilityClass {`  
    `Immutable = 0x20,`  
    `Leased    = 0x40,`  
    `Volatile  = 0x80,`  
`}`

`impl VolatilityClass {`  
    `pub const fn from_u8(v: u8) -> Result<Self, WireError> {`  
        `match v {`  
            `0x20 => Ok(Self::Immutable),`  
            `0x40 => Ok(Self::Leased),`  
            `0x80 => Ok(Self::Volatile),`  
            `_ => Err(WireError::InvalidVolatilityByte(v)),`  
        `}`  
    `}`  
`}`

`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub struct QidVolatilityExt {`  
    `pub class: VolatilityClass,`  
    `pub lease_generation: u64,`  
    `pub granted_mode: u8, // 0 = None, 1 = SharedRead, 2 = ExclusiveWrite`  
`}`

`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub struct StreamPrioExt {`  
    `pub priority_tier: u8, // 0 = Control, 1 = Metadata, 2 = Bulk`  
    `pub flow_credit: u32,  // 30-bit incremental window credit in bytes`  
`}`

`impl StreamPrioExt {`  
    `pub const fn to_u32(self) -> u32 {`  
        `((self.priority_tier as u32 & 0x3) << 30) | (self.flow_credit & 0x3FFF_FFFF)`  
    `}`

    `pub const fn from_u32(raw: u32) -> Self {`  
        `Self {`  
            `priority_tier: ((raw >> 30) & 0x3) as u8,`  
            `flow_credit: raw & 0x3FFF_FFFF,`  
        `}`  
    `}`  
`}`

`#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]`  
`pub struct ParsedExtensions {`  
    `pub remaining_budget_ns: Option<u64>,`  
    `pub cap_token: Option<[u8; 32]>,`  
    `pub qid_volatility: Option<QidVolatilityExt>,`  
    `pub stream_prio: Option<StreamPrioExt>,`  
    `pub obinary: bool,`  
    `pub stateless_cap: Option<StatelessCap>,`  
    `pub skipped_advisory_mask: u16,`  
`}`

`#[inline]`  
`const fn align_up_8(n: usize) -> usize {`  
    `(n + 7) & !7`  
`}`

`pub struct TlvWriter<'a> {`  
    `buf: &'a mut [u8],`  
    `pos: usize,`  
    `mask: u16,`  
    `last_type: Option<u8>,`  
`}`

`impl<'a> TlvWriter<'a> {`  
    `pub fn new(buf: &'a mut [u8]) -> Self {`  
        `Self { buf, pos: 0, mask: 0, last_type: None }`  
    `}`

    `pub fn push_raw(&mut self, bit_index: u8, value: &[u8]) -> Result<(), WireError> {`  
        `if bit_index >= 16 {`  
            `return Err(WireError::NonAscendingOrDuplicateTlv(bit_index));`  
        `}`  
        `if let Some(prev) = self.last_type {`  
            `if bit_index <= prev {`  
                `return Err(WireError::NonAscendingOrDuplicateTlv(bit_index));`  
            `}`  
        `}`  
        `let val_len = value.len();`  
        `if val_len > (u16::MAX as usize - 8) {`  
            `return Err(WireError::InvalidTlvValueLen);`  
        `}`  
        `let rec_len = align_up_8(4 + val_len);`  
        `if self.pos + rec_len > self.buf.len() {`  
            `return Err(WireError::BufferTooSmall);`  
        `}`

        `let start = self.pos;`  
        `self.buf[start] = bit_index;`  
        `self.buf[start + 1] = 0;`  
        `self.buf[start + 2..start + 4].copy_from_slice(&(val_len as u16).to_le_bytes());`  
        `self.buf[start + 4..start + 4 + val_len].copy_from_slice(value);`  
        `for b in &mut self.buf[start + 4 + val_len..start + rec_len] {`  
            `*b = 0;`  
        `}`

        `self.pos += rec_len;`  
        `self.mask |= 1u16 << bit_index;`  
        `self.last_type = Some(bit_index);`  
        `Ok(())`  
    `}`

    `pub fn push_deadline(&mut self, remaining_budget_ns: u64) -> Result<(), WireError> {`  
        `self.push_raw(0, &remaining_budget_ns.to_le_bytes())`  
    `}`

    `pub fn push_cap_token(&mut self, token: &[u8; 32]) -> Result<(), WireError> {`  
        `self.push_raw(1, token)`  
    `}`

    `pub fn push_qid_volatility(&mut self, v: QidVolatilityExt) -> Result<(), WireError> {`  
        `let mut raw = [0u8; 10];`  
        `raw[0] = v.class as u8;`  
        `raw[1..9].copy_from_slice(&v.lease_generation.to_le_bytes());`  
        `raw[9] = v.granted_mode;`  
        `self.push_raw(2, &raw)`  
    `}`

    `pub fn push_stream_prio(&mut self, prio: StreamPrioExt) -> Result<(), WireError> {`  
        `self.push_raw(3, &prio.to_u32().to_le_bytes())`  
    `}`

    `pub fn push_obinary(&mut self) -> Result<(), WireError> {`  
        `self.push_raw(4, &[])`  
    `}`

    `pub fn push_stateless_cap(&mut self, cap: &StatelessCap) -> Result<(), WireError> {`  
        `self.push_raw(5, &cap.to_wire())`  
    `}`

    `pub fn finish(self) -> (u16, u16) {`  
        `(self.mask, self.pos as u16)`  
    `}`  
`}`

`pub fn decode_tlvs(`  
    `ext_mask: u16,`  
    `fid_handle: [u8; 8],`  
    `tlv_slice: &[u8],`  
`) -> Result<ParsedExtensions, WireError> {`  
    `if (tlv_slice.len() & 0x7) != 0 {`  
        `return Err(WireError::UnalignedTlvBlock(tlv_slice.len() as u16));`  
    `}`  
    `let unknown_mandatory = (ext_mask & MANDATORY_ZONE_MASK) & !KNOWN_MANDATORY_MASK;`  
    `if unknown_mandatory != 0 {`  
        `return Err(WireError::UnknownMandatoryExtension(unknown_mandatory));`  
    `}`

    `let mut out = ParsedExtensions::default();`  
    `let mut cursor = 0usize;`  
    `let mut seen_mask = 0u16;`  
    `let mut prev_type: Option<u8> = None;`

    `while cursor < tlv_slice.len() {`  
        `if tlv_slice.len() - cursor < 8 {`  
            `return Err(WireError::Truncated);`  
        `}`  
        `let tlv_type = tlv_slice[cursor];`  
        `let reserved = tlv_slice[cursor + 1];`  
        `let val_len = u16::from_le_bytes([tlv_slice[cursor + 2], tlv_slice[cursor + 3]]) as usize;`

        `if reserved != 0 || tlv_type >= 16 {`  
            `return Err(WireError::NonZeroReservedOrPadding);`  
        `}`  
        `if let Some(prev) = prev_type {`  
            `if tlv_type <= prev {`  
                `return Err(WireError::NonAscendingOrDuplicateTlv(tlv_type));`  
            `}`  
        `}`

        `let rec_len = align_up_8(4 + val_len);`  
        `if cursor + rec_len > tlv_slice.len() {`  
            `return Err(WireError::Truncated);`  
        `}`

        `for &pad_byte in &tlv_slice[cursor + 4 + val_len..cursor + rec_len] {`  
            `if pad_byte != 0 {`  
                `return Err(WireError::NonZeroReservedOrPadding);`  
            `}`  
        `}`

        `let val = &tlv_slice[cursor + 4..cursor + 4 + val_len];`  
        `let bit = 1u16 << tlv_type;`  
        `if (ext_mask & bit) == 0 {`  
            `return Err(WireError::ExtMaskLengthMismatch);`  
        `}`

        `match tlv_type {`  
            `0 => {`  
                `if val_len != 8 { return Err(WireError::InvalidTlvValueLen); }`  
                `let mut b = [0u8; 8];`  
                `b.copy_from_slice(val);`  
                `let budget = u64::from_le_bytes(b);`  
                `if budget == 0 { return Err(WireError::DeadlineExpired); }`  
                `out.remaining_budget_ns = Some(budget);`  
            `}`  
            `1 => {`  
                `if val_len != 32 { return Err(WireError::InvalidTlvValueLen); }`  
                `let mut tok = [0u8; 32];`  
                `tok.copy_from_slice(val);`  
                `out.cap_token = Some(tok);`  
            `}`  
            `2 => {`  
                `if val_len != 10 { return Err(WireError::InvalidTlvValueLen); }`  
                `let class = VolatilityClass::from_u8(val[0])?;`  
                `let mut gen_b = [0u8; 8];`  
                `gen_b.copy_from_slice(&val[1..9]);`  
                `out.qid_volatility = Some(QidVolatilityExt {`  
                    `class,`  
                    `lease_generation: u64::from_le_bytes(gen_b),`  
                    `granted_mode: val[9],`  
                `});`  
            `}`  
            `3 => {`  
                `if val_len != 4 { return Err(WireError::InvalidTlvValueLen); }`  
                `let raw = u32::from_le_bytes([val[0], val[1], val[2], val[3]]);`  
                `out.stream_prio = Some(StreamPrioExt::from_u32(raw));`  
            `}`  
            `4 => {`  
                `if val_len != 0 { return Err(WireError::InvalidTlvValueLen); }`  
                `out.obinary = true;`  
            `}`  
            `5 => {`  
                `if val_len != STATELESS_CAP_LEN {`  
                    `return Err(WireError::InvalidTlvValueLen);`  
                `}`  
                `if fid_handle != [0u8; 8] {`  
                    `return Err(WireError::ConflictingHandleEncoding);`  
                `}`  
                `out.stateless_cap = Some(StatelessCap::from_wire(val)?);`  
            `}`  
            `8..=15 => {`  
                `out.skipped_advisory_mask |= bit;`  
            `}`  
            `_ => return Err(WireError::UnknownMandatoryExtension(bit)),`  
        `}`

        `seen_mask |= bit;`  
        `prev_type = Some(tlv_type);`  
        `cursor += rec_len;`  
    `}`

    `if seen_mask != ext_mask {`  
        `return Err(WireError::ExtMaskLengthMismatch);`  
    `}`  
    `Ok(out)`  
`}`

``/// Subtracts local residence nanoseconds in-place at `exportfs` / mesh hops before re-sealing.``  
`pub fn deduct_deadline_in_place(`  
    `tlv_buf: &mut [u8],`  
    `ext_mask: u16,`  
    `elapsed_ns: u64,`  
`) -> Result<u64, WireError> {`  
    `if (ext_mask & EXT_DEADLINE) == 0 {`  
        `return Ok(u64::MAX);`  
    `}`  
    `if tlv_buf.len() < 16 || tlv_buf[0] != 0 || u16::from_le_bytes([tlv_buf[2], tlv_buf[3]]) != 8 {`  
        `return Err(WireError::InvalidTlvValueLen);`  
    `}`  
    `let mut b = [0u8; 8];`  
    `b.copy_from_slice(&tlv_buf[4..12]);`  
    `let rem = u64::from_le_bytes(b).saturating_sub(elapsed_ns);`  
    `if rem == 0 {`  
        `return Err(WireError::DeadlineExpired);`  
    `}`  
    `tlv_buf[4..12].copy_from_slice(&rem.to_le_bytes());`  
    `Ok(rem)`  
`}`

## **7\. Multi-Lane Session Multiplexer (port/src/mesh\_mux.rs)**

`#![no_std]`  
`#![forbid(unsafe_code)]`

`use crypto::lane::{`  
    `AeadPrimitives, Direction, LaneKeys, MeshLane, ReplayError, ReplayWindow, ScrubBytes,`  
    `TransportSemantics, HDR_MAC_DOMAIN, PKT_MAC_DOMAIN, REKEY_ACK_DOMAIN,`  
`};`  
`use crate::wire_aead::{`  
    `AeadHeader, FrameFlags, Opcode, WireError, AEAD_HEADER_LEN, HEADER_MAC_LEN,`  
    `MAX_MSIZE_CEILING, NOTAG, PAGE_SIZE, PAYLOAD_MAC_LEN,`  
`};`  
`use crate::wire_tlv::{decode_tlvs, ParsedExtensions};`

`pub const REKEY_AFTER_PACKETS: u64  = 1u64 << 48;`  
`pub const REKEY_ACK_TIMEOUT_NS: u64 = 5_000_000_000;`  
`pub const LEASE_ACK_TIMEOUT_NS: u64 = 5_000_000_000;`

`pub struct TxLaneState {`  
    `pub keys: LaneKeys,`  
    `pub next_seq: u64,`  
`}`

`pub struct RxLaneState {`  
    `pub keys: LaneKeys,`  
    `pub window: ReplayWindow,`  
`}`

`#[derive(Debug, Eq, PartialEq)]`  
`pub enum RekeyPhase {`  
    `Active,`  
    `ExchangeInFlight {`  
        `chained_transcript: [u8; 32],`  
    `},`  
    `AwaitingConfirm {`  
        `target_gen: u32,`  
        `deadline_ns: u64,`  
        `expected_confirm: [u8; 32],`  
    `},`  
`}`

``/// Fences unresponsive leaseholders per `client_id` so shared pooled channels stay up.``  
`#[derive(Copy, Clone, Debug, Default)]`  
`pub struct PooledClientFence {`  
    `pub client_id: u32,`  
    `pub min_valid_lease_gen: u64,`  
    `pub pending_revoke_deadline_ns: Option<u64>,`  
`}`

`impl PooledClientFence {`  
    `pub fn on_tick(&mut self, now_ns: u64, current_server_gen: u64) -> bool {`  
        `if let Some(deadline) = self.pending_revoke_deadline_ns {`  
            `if now_ns >= deadline {`  
                `self.min_valid_lease_gen = current_server_gen.saturating_add(1);`  
                `self.pending_revoke_deadline_ns = None;`  
                `return true;`  
            `}`  
        `}`  
        `false`  
    `}`  
`}`

`pub struct VerifiedHeader {`  
    `pub header: AeadHeader,`  
    `pub extensions: ParsedExtensions,`  
    `pub ciphertext_offset: usize,`  
    `pub ciphertext_len: usize,`  
`}`

`pub struct MeshSessionMux {`  
    `pub negotiated_msize: u32,`  
    `pub semantics: [TransportSemantics; MeshLane::COUNT],`  
    `pub tx_gen: u32,`  
    `pub rx_gen: u32,`  
    `pub transcript_hash: [u8; 32],`  
    `pub tx_lanes: [TxLaneState; MeshLane::COUNT],`  
    `pub rx_lanes: [RxLaneState; MeshLane::COUNT],`  
    `staged_rx_lanes: Option<[RxLaneState; MeshLane::COUNT]>,`  
    `retiring_tx_prk: Option<ScrubBytes<32>>,`  
    `pub rekey_phase: RekeyPhase,`  
    `pub rekey_threshold: u64,`  
`}`

`impl MeshSessionMux {`  
    `pub fn bootstrap<C: AeadPrimitives>(`  
        `crypto: &C,`  
        `tx_dir: Direction,`  
        `rx_dir: Direction,`  
        `handshake_transcript: [u8; 32],`  
        `session_secret: &[u8; 32],`  
        `negotiated_msize: u32,`  
        `datagram_mesh: bool,`  
    `) -> Self {`  
        `let prk = crypto.hkdf_extract(&handshake_transcript, session_secret);`  
        `let semantics = if datagram_mesh {`  
            `[`  
                `TransportSemantics::ReliableOrdered,`  
                `TransportSemantics::DatagramSlidingWindow,`  
                `TransportSemantics::DatagramSlidingWindow,`  
            `]`  
        `} else {`  
            `[TransportSemantics::ReliableOrdered; MeshLane::COUNT]`  
        `};`

        `let tx_lanes = MeshLane::ALL.map(|lane| TxLaneState {`  
            `keys: LaneKeys::derive(crypto, prk.expose(), tx_dir, lane, 0),`  
            `next_seq: 0,`  
        `});`  
        `let rx_lanes = MeshLane::ALL.map(|lane| RxLaneState {`  
            `keys: LaneKeys::derive(crypto, prk.expose(), rx_dir, lane, 0),`  
            `window: ReplayWindow::new(),`  
        `});`

        `Self {`  
            `negotiated_msize: negotiated_msize.min(MAX_MSIZE_CEILING),`  
            `semantics,`  
            `tx_gen: 0,`  
            `rx_gen: 0,`  
            `transcript_hash: handshake_transcript,`  
            `tx_lanes,`  
            `rx_lanes,`  
            `staged_rx_lanes: None,`  
            `retiring_tx_prk: None,`  
            `rekey_phase: RekeyPhase::Active,`  
            `rekey_threshold: REKEY_AFTER_PACKETS,`  
        `}`  
    `}`

    `pub fn install_staged_rx(&mut self, next_transcript: [u8; 32], staged: [RxLaneState; MeshLane::COUNT]) {`  
        `self.transcript_hash = next_transcript;`  
        `self.staged_rx_lanes = Some(staged);`  
    `}`

    `pub fn needs_rekey(&self) -> bool {`  
        `self.rekey_phase == RekeyPhase::Active`  
            `&& self.tx_lanes.iter().any(|l| l.next_seq >= self.rekey_threshold)`  
    `}`

    `fn crypt_body<C: AeadPrimitives>(`  
        `crypto: &C,`  
        `keys: &LaneKeys,`  
        `seq_nonce: u64,`  
        `page_aligned: bool,`  
        `param_len: usize,`  
        `body_buf: &mut [u8],`  
    `) -> Result<(), WireError> {`  
        `let nonce = keys.build_nonce(seq_nonce);`  
        `if !page_aligned {`  
            `crypto.chacha20_xor(keys.cipher_key.expose(), &nonce, 0, body_buf);`  
            `return Ok(());`  
        `}`  
        `if param_len > 64 || body_buf.len() < param_len {`  
            `return Err(WireError::InvalidParamBlockLen(param_len));`  
        `}`  
        `let (params, pages) = body_buf.split_at_mut(param_len);`  
        `if (pages.len() % PAGE_SIZE) != 0 {`  
            `return Err(WireError::UnalignedPayloadPages(pages.len()));`  
        `}`  
        `crypto.chacha20_xor(keys.cipher_key.expose(), &nonce, 0, params);`  
        `for (page_idx, page) in pages.chunks_exact_mut(PAGE_SIZE).enumerate() {`  
            `let block_counter = 1u32 + 64u32 * (page_idx as u32);`  
            `crypto.chacha20_xor(keys.cipher_key.expose(), &nonce, block_counter, page);`  
        `}`  
        `Ok(())`  
    `}`

    `#[allow(clippy::too_many_arguments)]`  
    `pub fn seal_in_place<C: AeadPrimitives>(`  
        `&mut self,`  
        `crypto: &C,`  
        `lane: MeshLane,`  
        `opcode: Opcode,`  
        `tag: u16,`  
        `mut flags: FrameFlags,`  
        `fid_handle: [u8; 8],`  
        `ext_mask: u16,`  
        `tlv_bytes: &[u8],`  
        `param_len: usize,`  
        `body_len: usize,`  
        `out_frame: &mut [u8],`  
    `) -> Result<usize, WireError> {`  
        `let lane_idx = lane as usize;`  
        `let seq = self.tx_lanes[lane_idx].next_seq;`  
        `if seq == u64::MAX {`  
            `return Err(WireError::Replay(ReplayError::SequenceExhausted));`  
        `}`  
        `if (tlv_bytes.len() & 0x7) != 0 {`  
            `return Err(WireError::UnalignedTlvBlock(tlv_bytes.len() as u16));`  
        `}`

        `if body_len > 0 {`  
            `flags.0 |= FrameFlags::HAS_PAYLOAD;`  
        `} else {`  
            `flags.0 &= !(FrameFlags::HAS_PAYLOAD | FrameFlags::PAGE_ALIGNED);`  
        `}`  
        `flags.validate()?;`

        `let hdr_end = AEAD_HEADER_LEN + tlv_bytes.len();`  
        `let ct_start = hdr_end + HEADER_MAC_LEN;`  
        `let ct_end = ct_start + body_len;`  
        `let total_len = ct_end + if flags.has_payload() { PAYLOAD_MAC_LEN } else { 0 };`

        `if total_len > (self.negotiated_msize as usize) || total_len > out_frame.len() {`  
            `return Err(WireError::BufferTooSmall);`  
        `}`

        `let hdr = AeadHeader::new(`  
            `total_len as u32,`  
            `opcode,`  
            `tag,`  
            `flags,`  
            `fid_handle,`  
            `seq,`  
            `ext_mask,`  
            `tlv_bytes.len() as u16,`  
        `);`  
        `out_frame[0..AEAD_HEADER_LEN].copy_from_slice(&hdr.to_bytes());`  
        `out_frame[AEAD_HEADER_LEN..hdr_end].copy_from_slice(tlv_bytes);`

        `let tx = &mut self.tx_lanes[lane_idx];`  
        `let hdr_mac_full = crypto.keyed_blake3(`  
            `tx.keys.mac_key.expose(),`  
            `HDR_MAC_DOMAIN,`  
            `&out_frame[0..hdr_end],`  
        `);`  
        `out_frame[hdr_end..ct_start].copy_from_slice(&hdr_mac_full[0..HEADER_MAC_LEN]);`

        `if flags.has_payload() {`  
            `Self::crypt_body(`  
                `crypto,`  
                `&tx.keys,`  
                `seq,`  
                `flags.is_page_aligned(),`  
                `param_len,`  
                `&mut out_frame[ct_start..ct_end],`  
            `)?;`  
            `let pkt_mac = crypto.keyed_blake3(`  
                `tx.keys.mac_key.expose(),`  
                `PKT_MAC_DOMAIN,`  
                `&out_frame[0..ct_end],`  
            `);`  
            `out_frame[ct_end..total_len].copy_from_slice(&pkt_mac);`  
        `}`

        `tx.next_seq += 1;`  
        `Ok(total_len)`  
    `}`

    ``/// Stage 1 Ingress: Validates `msize`, 16-byte Header MAC, anti-replay window, and TLVs``  
    ``/// before allocating `ds/` `UninitializedFrame` backing pages.``  
    `pub fn verify_header_stage<C: AeadPrimitives>(`  
        `&self,`  
        `crypto: &C,`  
        `lane: MeshLane,`  
        `ingress_prefix: &[u8],`  
    `) -> Result<VerifiedHeader, WireError> {`  
        `let hdr = AeadHeader::decode_bounded(ingress_prefix, self.negotiated_msize)?;`  
        `let ext_len = hdr.ext_len() as usize;`  
        `let hdr_end = AEAD_HEADER_LEN + ext_len;`  
        `let ct_start = hdr_end + HEADER_MAC_LEN;`

        `if ingress_prefix.len() < ct_start {`  
            `return Err(WireError::Truncated);`  
        `}`

        `let lane_idx = lane as usize;`  
        `let rx = &self.rx_lanes[lane_idx];`  
        `rx.window.check(hdr.seq_nonce(), self.semantics[lane_idx])?;`

        `let expected_hdr_mac = crypto.keyed_blake3(`  
            `rx.keys.mac_key.expose(),`  
            `HDR_MAC_DOMAIN,`  
            `&ingress_prefix[0..hdr_end],`  
        `);`  
        `if !crypto.ct_eq(&expected_hdr_mac[0..HEADER_MAC_LEN], &ingress_prefix[hdr_end..ct_start]) {`  
            `return Err(WireError::HeaderMacMismatch);`  
        `}`

        `let extensions = decode_tlvs(`  
            `hdr.ext_mask(),`  
            `hdr.fid_handle,`  
            `&ingress_prefix[AEAD_HEADER_LEN..hdr_end],`  
        `)?;`  
        `let flags = FrameFlags(hdr.flags);`  
        `let total_size = hdr.size() as usize;`  
        `let ct_len = if flags.has_payload() {`  
            `total_size - ct_start - PAYLOAD_MAC_LEN`  
        `} else {`  
            `0`  
        `};`

        `Ok(VerifiedHeader {`  
            `header: hdr,`  
            `extensions,`  
            `ciphertext_offset: ct_start,`  
            `ciphertext_len: ct_len,`  
        `})`  
    `}`

    `/// Stage 2 Ingress: Verifies full Payload MAC, commits replay window, and optionally decrypts inline.`  
    `pub fn finalize_ingress_packet<C: AeadPrimitives>(`  
        `&mut self,`  
        `crypto: &C,`  
        `lane: MeshLane,`  
        `verified: &VerifiedHeader,`  
        `full_packet: &mut [u8],`  
        `decrypt_inline: bool,`  
        `param_len: usize,`  
    `) -> Result<(), WireError> {`  
        `let total = verified.header.size() as usize;`  
        `if full_packet.len() < total {`  
            `return Err(WireError::Truncated);`  
        `}`  
        `let lane_idx = lane as usize;`  
        `let seq = verified.header.seq_nonce();`  
        `let flags = FrameFlags(verified.header.flags);`

        `self.rx_lanes[lane_idx].window.check(seq, self.semantics[lane_idx])?;`

        `if flags.has_payload() {`  
            `let ct_end = verified.ciphertext_offset + verified.ciphertext_len;`  
            `let expected_mac = crypto.keyed_blake3(`  
                `self.rx_lanes[lane_idx].keys.mac_key.expose(),`  
                `PKT_MAC_DOMAIN,`  
                `&full_packet[0..ct_end],`  
            `);`  
            `if !crypto.ct_eq(&expected_mac, &full_packet[ct_end..total]) {`  
                `if self.semantics[lane_idx] == TransportSemantics::ReliableOrdered {`  
                    `self.zeroize_all();`  
                `}`  
                `return Err(WireError::PayloadMacMismatch);`  
            `}`  
            `if decrypt_inline {`  
                `Self::crypt_body(`  
                    `crypto,`  
                    `&self.rx_lanes[lane_idx].keys,`  
                    `seq,`  
                    `flags.is_page_aligned(),`  
                    `param_len,`  
                    `&mut full_packet[verified.ciphertext_offset..ct_end],`  
                `)?;`  
            `}`  
        `}`

        `if verified.header.tag() == NOTAG {`  
            `let op = Opcode::from_u8(verified.header.msg_type)?;`  
            `let legal_notag = matches!(`  
                `op,`  
                `Opcode::Tversion | Opcode::Rversion | Opcode::Trekey | Opcode::Rrekey`  
                `| Opcode::Tauth | Opcode::Rauth | Opcode::Tread | Opcode::Rread`  
                `| Opcode::Twrite | Opcode::Rwrite`  
            `);`  
            `if !legal_notag {`  
                `self.zeroize_all();`  
                `return Err(WireError::UnexpectedRekeyMessage);`  
            `}`  
        `}`

        `self.rx_lanes[lane_idx].window.commit(seq);`  
        `Ok(())`  
    `}`

    ``/// Lazy single-page decryptor invoked from the `ds/` page-fault handler at $1+64\cdot page\_idx$.``  
    `pub fn decrypt_single_dma_page<C: AeadPrimitives>(`  
        `&self,`  
        `crypto: &C,`  
        `lane: MeshLane,`  
        `packet_seq_nonce: u64,`  
        `page_idx: u32,`  
        `frame_4k: &mut [u8; PAGE_SIZE],`  
    `) {`  
        `let rx = &self.rx_lanes[lane as usize];`  
        `let nonce = rx.keys.build_nonce(packet_seq_nonce);`  
        `let block_counter = 1u32 + 64u32 * page_idx;`  
        `crypto.chacha20_xor(rx.keys.cipher_key.expose(), &nonce, block_counter, frame_4k);`  
    `}`

    `pub fn cutover_tx_generation<C: AeadPrimitives>(`  
        `&mut self,`  
        `crypto: &C,`  
        `tx_dir: Direction,`  
        `rx_dir: Direction,`  
        `next_transcript: [u8; 32],`  
        `new_session_secret: &[u8; 32],`  
        `now_ns: u64,`  
    `) {`  
        `let target_gen = self.tx_gen.wrapping_add(1);`  
        `let new_prk = crypto.hkdf_extract(&next_transcript, new_session_secret);`

        `let new_tx = MeshLane::ALL.map(|lane| TxLaneState {`  
            `keys: LaneKeys::derive(crypto, new_prk.expose(), tx_dir, lane, target_gen),`  
            `next_seq: 0,`  
        `});`  
        `let new_rx = MeshLane::ALL.map(|lane| RxLaneState {`  
            `keys: LaneKeys::derive(crypto, new_prk.expose(), rx_dir, lane, target_gen),`  
            `window: ReplayWindow::new(),`  
        `});`

        `let expected_confirm = crypto.keyed_blake3(`  
            `new_tx[MeshLane::Control as usize].keys.mac_key.expose(),`  
            `REKEY_ACK_DOMAIN,`  
            `&target_gen.to_le_bytes(),`  
        `);`

        `self.tx_lanes = new_tx;`  
        `self.tx_gen = target_gen;`  
        `self.staged_rx_lanes = Some(new_rx);`  
        `self.retiring_tx_prk = Some(new_prk);`  
        `self.transcript_hash = next_transcript;`  
        `self.rekey_phase = RekeyPhase::AwaitingConfirm {`  
            `target_gen,`  
            `deadline_ns: now_ns.saturating_add(REKEY_ACK_TIMEOUT_NS),`  
            `expected_confirm,`  
        `};`  
    `}`

    `` /// Note: caller runs `AeadBackingTable::materialize_retiring_generation` for `self.rx_gen` ``  
    ``/// right before invoking `on_peer_rekey_marker` so lazy sealed pages are materialized prior to key scrub.``  
    `pub fn on_peer_rekey_marker<C: AeadPrimitives>(`  
        `&mut self,`  
        `crypto: &C,`  
    `) -> Result<[u8; 32], WireError> {`  
        `let staged = self.staged_rx_lanes.take().ok_or(WireError::UnexpectedRekeyMessage)?;`  
        `let next_gen = self.rx_gen.wrapping_add(1);`  
        `let confirm = crypto.keyed_blake3(`  
            `staged[MeshLane::Control as usize].keys.mac_key.expose(),`  
            `REKEY_ACK_DOMAIN,`  
            `&next_gen.to_le_bytes(),`  
        `);`  
        `self.rx_lanes = staged;`  
        `self.rx_gen = next_gen;`  
        `Ok(confirm)`  
    `}`

    `pub fn on_peer_rekey_ack<C: AeadPrimitives>(`  
        `&mut self,`  
        `crypto: &C,`  
        `ack_gen: u32,`  
        `confirm: &[u8; 32],`  
    `) -> Result<(), WireError> {`  
        `match self.rekey_phase {`  
            `RekeyPhase::AwaitingConfirm { target_gen, expected_confirm, .. }`  
                `if ack_gen == target_gen && crypto.ct_eq(&expected_confirm, confirm) =>`  
            `{`  
                `self.retiring_tx_prk = None;`  
                `self.rekey_phase = RekeyPhase::Active;`  
                `Ok(())`  
            `}`  
            `_ => {`  
                `self.zeroize_all();`  
                `Err(WireError::UnexpectedRekeyMessage)`  
            `}`  
        `}`  
    `}`

    `pub fn poll_timeouts(&mut self, now_ns: u64) -> bool {`  
        `if let RekeyPhase::AwaitingConfirm { deadline_ns, .. } = self.rekey_phase {`  
            `if now_ns >= deadline_ns {`  
                `self.zeroize_all();`  
                `return true;`  
            `}`  
        `}`  
        `false`  
    `}`

    `pub fn zeroize_all(&mut self) {`  
        `for tx in &mut self.tx_lanes {`  
            `tx.keys.cipher_key.scrub();`  
            `tx.keys.mac_key.scrub();`  
            `tx.keys.nonce_prefix = [0; 4];`  
        `}`  
        `for rx in &mut self.rx_lanes {`  
            `rx.keys.cipher_key.scrub();`  
            `rx.keys.mac_key.scrub();`  
            `rx.keys.nonce_prefix = [0; 4];`  
        `}`  
        `self.staged_rx_lanes = None;`  
        `self.retiring_tx_prk = None;`  
        `self.transcript_hash = [0; 32];`  
    `}`  
`}`

## **8\. libstd\_r9 factotum Key Ring & RPC Engine (sys/src/cmd/factotum/src/rpc.rs)**

`#![forbid(unsafe_code)]`

`use std::collections::HashMap;`  
`use std::fmt::Write as _;`  
`use std::fs::File;`  
`use std::io::Read;`

`use crypto::lane::{AeadPrimitives, ScrubBytes};`  
`use crypto::noise_ik::{`  
    `node_id_from_pubkey, Dh25519, HandshakeOutcome, InitiatorHandshake, ResponderHandshake,`  
    `MSG1_LEN, MSG2_LEN,`  
`};`

`pub struct LocalIdentity {`  
    `pub domain: String,`  
    `pub user: String,`  
    `pub static_priv: ScrubBytes<32>,`  
    `pub static_pub: [u8; 32],`  
    `pub psk: ScrubBytes<32>,`  
`}`

``/// Keystore living exclusively in factotum's `noswap` + `private` + `RFNOLEGACY` heap.``  
`pub struct KeyRing {`  
    `pub identities: HashMap<String, LocalIdentity>,`  
    `pub pinned_peers: HashMap<[u8; 16], [u8; 32]>,`  
    `cap_signing_secret: ScrubBytes<32>,`  
    `server_epoch: u16,`  
    `next_client_id: u32,`  
`}`

`pub fn read_os_entropy() -> Result<[u8; 32], &'static str> {`  
    `let mut f = File::open("/dev/random").map_err(|_| "cannot open /dev/random")?;`  
    `let mut seed = [0u8; 32];`  
    `f.read_exact(&mut seed).map_err(|_| "short read on /dev/random")?;`  
    `Ok(seed)`  
`}`

`impl KeyRing {`  
    `pub fn new_from_dev_random<C: AeadPrimitives>(_crypto: &C) -> Result<Self, &'static str> {`  
        `let cap_sec = read_os_entropy()?;`  
        `Ok(Self {`  
            `identities: HashMap::new(),`  
            `pinned_peers: HashMap::new(),`  
            `cap_signing_secret: ScrubBytes::new(cap_sec),`  
            `server_epoch: 1,`  
            `next_client_id: 1,`  
        `})`  
    `}`

    `pub fn resolve_peer(&self, node_id: &[u8; 16]) -> Option<[u8; 32]> {`  
        `self.pinned_peers.get(node_id).copied()`  
    `}`

    ``/// Formats `/mnt/factotum/ctl` read output while strictly omitting `!priv` and `!psk`.``  
    `pub fn format_sanitized_ctl_listing(&self) -> String {`  
        `let mut out = String::new();`  
        `for id in self.identities.values() {`  
            `let _ = writeln!(`  
                `out,`  
                `"key proto=noise_ik dom={} user={} pub={}",`  
                `id.domain,`  
                `id.user,`  
                `encode_hex(&id.static_pub)`  
            `);`  
        `}`  
        `for (nid, pubk) in &self.pinned_peers {`  
            `let _ = writeln!(`  
                `out,`  
                `"key proto=noise_ik role=peer node={} rs={}",`  
                `encode_hex(nid),`  
                `encode_hex(pubk)`  
            `);`  
        `}`  
        `out`  
    `}`

    ``/// Parses `key ...` and `delkey ...` commands written to `/mnt/factotum/ctl`.``  
    `pub fn apply_ctl_command<C: AeadPrimitives, D: Dh25519>(`  
        `&mut self,`  
        `crypto: &C,`  
        `dh: &D,`  
        `raw: &[u8],`  
    `) -> Result<(), &'static str> {`  
        `let text = core::str::from_utf8(raw).map_err(|_| "ctl: invalid utf-8")?;`  
        `for line in text.lines() {`  
            `let line = line.trim();`  
            `if line.is_empty() {`  
                `continue;`  
            `}`  
            `if let Some(rest) = line.strip_prefix("key ") {`  
                `let mut dom = "mesh";`  
                `let mut user = "glenda";`  
                `let mut role = "local";`  
                `let mut priv_k: Option<[u8; 32]> = None;`  
                `let mut psk_k = [0u8; 32];`  
                `let mut peer_rs: Option<[u8; 32]> = None;`  
                `let mut peer_nid: Option<[u8; 16]> = None;`

                `for kv in rest.split_whitespace() {`  
                    `if let Some((k, v)) = kv.split_once('=') {`  
                        `match k {`  
                            `"dom" => dom = v,`  
                            `"user" => user = v,`  
                            `"role" => role = v,`  
                            `"!priv" => priv_k = decode_hex::<32>(v),`  
                            `"!psk" => psk_k = decode_hex::<32>(v).ok_or("bad !psk hex")?,`  
                            `"rs" => peer_rs = decode_hex::<32>(v),`  
                            `"node" => peer_nid = decode_hex::<16>(v),`  
                            `_ => {}`  
                        `}`  
                    `}`  
                `}`

                `if role == "peer" {`  
                    `let rs = peer_rs.ok_or("peer key missing rs=")?;`  
                    `let nid = peer_nid.unwrap_or_else(|| node_id_from_pubkey(crypto, &rs));`  
                    `self.pinned_peers.insert(nid, rs);`  
                `} else {`  
                    `let sk = priv_k.ok_or("identity key missing !priv=")?;`  
                    `let pk = dh.pubkey_from_secret(&sk);`  
                    `self.identities.insert(`  
                        `dom.to_owned(),`  
                        `LocalIdentity {`  
                            `domain: dom.to_owned(),`  
                            `user: user.to_owned(),`  
                            `static_priv: ScrubBytes::new(sk),`  
                            `static_pub: pk,`  
                            `psk: ScrubBytes::new(psk_k),`  
                        `},`  
                    `);`  
                `}`  
            `} else if let Some(rest) = line.strip_prefix("delkey ") {`  
                `for kv in rest.split_whitespace() {`  
                    `if let Some(("node", v)) = kv.split_once('=') {`  
                        `if let Some(nid) = decode_hex::<16>(v) {`  
                            `self.pinned_peers.remove(&nid);`  
                        `}`  
                    `}`  
                `}`  
            `} else {`  
                `return Err("unknown ctl verb");`  
            `}`  
        `}`  
        `Ok(())`  
    `}`

    `pub fn mint_cap_grant<C: AeadPrimitives>(`  
        `&mut self,`  
        `crypto: &C,`  
        `peer_pub: &[u8; 32],`  
    `) -> [u8; 48] {`  
        `let client_id = self.next_client_id;`  
        `self.next_client_id = self.next_client_id.wrapping_add(1).max(1);`

        `let mut token_body = [0u8; 38];`  
        `token_body[0..32].copy_from_slice(peer_pub);`  
        `token_body[32..36].copy_from_slice(&client_id.to_le_bytes());`  
        `token_body[36..38].copy_from_slice(&self.server_epoch.to_le_bytes());`

        `let cap_token = crypto.keyed_blake3(`  
            `self.cap_signing_secret.expose(),`  
            `b"r9 ext cap token",`  
            `&token_body,`  
        `);`

        `let mut grant = [0u8; 48];`  
        `grant[0..32].copy_from_slice(&cap_token);`  
        `grant[32..36].copy_from_slice(&client_id.to_le_bytes());`  
        `grant[36..38].copy_from_slice(&self.server_epoch.to_le_bytes());`  
        `grant`  
    `}`  
`}`

`pub enum RpcState {`  
    `Unconfigured,`  
    `ClientWaitReadMsg1 { out_msg1: [u8; MSG1_LEN], hs: InitiatorHandshake },`  
    `ClientWaitWriteMsg2 { hs: InitiatorHandshake },`  
    `ServerWaitWriteMsg1 { domain: String, hs: ResponderHandshake },`  
    `ServerWaitReadMsg2 { out_msg2: [u8; MSG2_LEN], outcome: HandshakeOutcome },`  
    `Done { outcome: HandshakeOutcome },`  
    `Failed(&'static str),`  
`}`

`impl RpcState {`  
    `pub fn handle_rpc_write<C: AeadPrimitives, D: Dh25519>(`  
        `&mut self,`  
        `crypto: &C,`  
        `dh: &D,`  
        `keyring: &mut KeyRing,`  
        `req: &[u8],`  
    `) -> &'static str {`  
        `if let Some(cmd) = req.strip_prefix(b"start ") {`  
            `return self.start_session(crypto, dh, keyring, cmd);`  
        `}`  
        `if let Some(payload) = req.strip_prefix(b"write ") {`  
            `return self.step_inbound(crypto, dh, keyring, payload);`  
        `}`  
        `*self = Self::Failed("bad rpc verb");`  
        `"error bad rpc verb"`  
    `}`

    `fn start_session<C: AeadPrimitives, D: Dh25519>(`  
        `&mut self,`  
        `crypto: &C,`  
        `dh: &D,`  
        `keyring: &KeyRing,`  
        `cmd_bytes: &[u8],`  
    `) -> &'static str {`  
        `let Ok(cmd_str) = core::str::from_utf8(cmd_bytes) else {`  
            `return "error utf8";`  
        `};`  
        `let mut proto = "";`  
        `let mut role = "";`  
        `let mut dom = "mesh";`  
        `let mut peer_node_id: Option<[u8; 16]> = None;`  
        `let mut direct_rs: Option<[u8; 32]> = None;`

        `for kv in cmd_str.split_whitespace() {`  
            `if let Some((k, v)) = kv.split_once('=') {`  
                `match k {`  
                    `"proto" => proto = v,`  
                    `"role" => role = v,`  
                    `"dom" => dom = v,`  
                    `"node" => peer_node_id = decode_hex::<16>(v),`  
                    `"rs" => direct_rs = decode_hex::<32>(v),`  
                    `_ => {}`  
                `}`  
            `}`  
        `}`

        `if proto != "noise_ik" {`  
            `return "error unsupported proto";`  
        `}`  
        `let Some(id) = keyring.identities.get(dom) else {`  
            `return "needkey proto=noise_ik";`  
        `};`  
        `let Ok(ephem_sec) = read_os_entropy() else {`  
            `return "error rng";`  
        `};`

        `let prologue = b"9P2000.aead/factotum";`

        `match role {`  
            `"client" => {`  
                `let rs = direct_rs.or_else(|| {`  
                    `peer_node_id.and_then(|nid| keyring.resolve_peer(&nid))`  
                `});`  
                `let Some(remote_pub) = rs else {`  
                    `return "needkey peer=rs";`  
                `};`  
                `let mut hs = InitiatorHandshake::new(`  
                    `crypto,`  
                    `dh,`  
                    `prologue,`  
                    `*id.static_priv.expose(),`  
                    `ephem_sec,`  
                    `remote_pub,`  
                    `*id.psk.expose(),`  
                `);`  
                `let mut msg1 = [0u8; MSG1_LEN];`  
                `let client_meta = [0u8; 16];`  
                `if hs.write_msg1(crypto, dh, &client_meta, &mut msg1).is_err() {`  
                    `*self = Self::Failed("dh error");`  
                    `return "error dh";`  
                `}`  
                `*self = Self::ClientWaitReadMsg1 { out_msg1: msg1, hs };`  
                `"ok"`  
            `}`  
            `"server" => {`  
                `let hs = ResponderHandshake::new(`  
                    `crypto,`  
                    `dh,`  
                    `prologue,`  
                    `*id.static_priv.expose(),`  
                    `ephem_sec,`  
                    `*id.psk.expose(),`  
                `);`  
                `*self = Self::ServerWaitWriteMsg1 { domain: dom.into(), hs };`  
                `"ok"`  
            `}`  
            `_ => "error role",`  
        `}`  
    `}`

    `fn step_inbound<C: AeadPrimitives, D: Dh25519>(`  
        `&mut self,`  
        `crypto: &C,`  
        `dh: &D,`  
        `keyring: &mut KeyRing,`  
        `payload: &[u8],`  
    `) -> &'static str {`  
        `let prev = core::mem::replace(self, Self::Failed("transient"));`  
        `match prev {`  
            `Self::ClientWaitWriteMsg2 { hs } => {`  
                `let Ok(msg2): Result<&[u8; MSG2_LEN], _> = payload.try_into() else {`  
                    `return "error msg2 len";`  
                `};`  
                `match hs.read_msg2(crypto, dh, msg2) {`  
                    `Ok(outcome) => {`  
                        `*self = Self::Done { outcome };`  
                        `"ok"`  
                    `}`  
                    `Err(_) => "error auth failed",`  
                `}`  
            `}`  
            `Self::ServerWaitWriteMsg1 { mut hs, .. } => {`  
                `let Ok(msg1): Result<&[u8; MSG1_LEN], _> = payload.try_into() else {`  
                    `return "error msg1 len";`  
                `};`  
                `let Ok((peer_pub, _meta)) = hs.read_msg1(crypto, dh, msg1) else {`  
                    `return "error msg1 mac";`  
                `};`  
                `let grant = keyring.mint_cap_grant(crypto, &peer_pub);`  
                `let mut msg2 = [0u8; MSG2_LEN];`  
                `match hs.write_msg2(crypto, dh, &grant, &mut msg2) {`  
                    `Ok(outcome) => {`  
                        `*self = Self::ServerWaitReadMsg2 { out_msg2: msg2, outcome };`  
                        `"ok"`  
                    `}`  
                    `Err(_) => "error msg2 seal",`  
                `}`  
            `}`  
            `_ => "error phase",`  
        `}`  
    `}`

    ``/// Binary output layout on `"done"`:``  
    ``///   `b"done " (5B) || S_session (32B) || cap_token (32B) || peer_node_id (16B)` = 85 bytes.``  
    `pub fn handle_rpc_read(&mut self, out: &mut [u8]) -> usize {`  
        `let prev = core::mem::replace(self, Self::Failed("transient"));`  
        `match prev {`  
            `Self::ClientWaitReadMsg1 { out_msg1, hs } => {`  
                `let prefix = b"write ";`  
                `let total = prefix.len() + MSG1_LEN;`  
                `out[..prefix.len()].copy_from_slice(prefix);`  
                `out[prefix.len()..total].copy_from_slice(&out_msg1);`  
                `*self = Self::ClientWaitWriteMsg2 { hs };`  
                `total`  
            `}`  
            `Self::ServerWaitReadMsg2 { out_msg2, outcome } => {`  
                `let prefix = b"write ";`  
                `let total = prefix.len() + MSG2_LEN;`  
                `out[..prefix.len()].copy_from_slice(prefix);`  
                `out[prefix.len()..total].copy_from_slice(&out_msg2);`  
                `*self = Self::Done { outcome };`  
                `total`  
            `}`  
            `Self::Done { ref outcome } => {`  
                `let prefix = b"done ";`  
                `out[0..5].copy_from_slice(prefix);`  
                `out[5..37].copy_from_slice(outcome.session_secret.expose());`  
                `out[37..69].copy_from_slice(&outcome.cap_grant[0..32]);`  
                `out[69..85].copy_from_slice(&outcome.peer_node_id);`  
                ``*self = Self::Unconfigured; // Drops `outcome`, scrubbing `session_secret`!``  
                `85`  
            `}`  
            `Self::Failed(reason) => {`  
                `let b = reason.as_bytes();`  
                `let n = b.len().min(out.len());`  
                `out[..n].copy_from_slice(&b[..n]);`  
                `*self = Self::Failed(reason);`  
                `n`  
            `}`  
            `other => {`  
                `*self = other;`  
                `let msg = b"phase wait";`  
                `out[..msg.len()].copy_from_slice(msg);`  
                `msg.len()`  
            `}`  
        `}`  
    `}`  
`}`

`fn encode_hex(bytes: &[u8]) -> String {`  
    `const HEX: &[u8; 16] = b"0123456789abcdef";`  
    `let mut s = String::with_capacity(bytes.len() * 2);`  
    `for &b in bytes {`  
        `s.push(HEX[(b >> 4) as usize] as char);`  
        `s.push(HEX[(b & 0x0f) as usize] as char);`  
    `}`  
    `s`  
`}`

`fn decode_hex<const N: usize>(s: &str) -> Option<[u8; N]> {`  
    `if s.len() != N * 2 {`  
        `return None;`  
    `}`  
    `let bytes = s.as_bytes();`  
    `let mut out = [0u8; N];`  
    `for i in 0..N {`  
        `let hi = hex_nibble(bytes[2 * i])?;`  
        `let lo = hex_nibble(bytes[2 * i + 1])?;`  
        `out[i] = (hi << 4) | lo;`  
    `}`  
    `Some(out)`  
`}`

`const fn hex_nibble(b: u8) -> Option<u8> {`  
    `match b {`  
        `b'0'..=b'9' => Some(b - b'0'),`  
        `b'a'..=b'f' => Some(b - b'a' + 10),`  
        `b'A'..=b'F' => Some(b - b'A' + 10),`  
        `_ => None,`  
    `}`  
`}`

## **9\. libstd\_r9 factotum 9P Daemon (sys/src/cmd/factotum/src/main.rs)**

``//! Plan r9 `factotum` daemon built on `libstd_r9`.``  
``//! Serves `/mnt/factotum/{ctl, rpc, proto, confirm, needkey}` over `#|` and `#s`.``

`mod rpc;`

``/// Isolated Plan 9 syscall boundary for `UNSAFE-AUDIT.md` tracking.``  
`mod pal {`  
    `pub const MREPL: i32 = 0x0000;`  
    `pub const RFNOTEG: i32 = 1 << 2;`  
    `pub const RFNOLEGACY: i32 = 1 << 15;`

    `#[cfg(target_os = "plan9")]`  
    `unsafe extern "C" {`  
        `fn rfork(flags: i32) -> i32;`  
        `fn mount(fd: i32, afd: i32, old: *const u8, flags: i32, aname: *const u8) -> i32;`  
    `}`

    `pub fn harden_namespace() -> Result<(), &'static str> {`  
        `#[cfg(target_os = "plan9")]`  
        `// SAFETY: Invokes kernel rfork with bitmask flags only; no pointers cross boundary.`  
        `unsafe {`  
            `if rfork(RFNOTEG | RFNOLEGACY) < 0 {`  
                `return Err("rfork(RFNOLEGACY) failed");`  
            `}`  
        `}`  
        `Ok(())`  
    `}`

    `pub fn sys_mount_fd(fd: i32, mountpoint_cstr: &[u8], flags: i32) -> Result<(), &'static str> {`  
        `if mountpoint_cstr.last() != Some(&0) {`  
            `return Err("mountpoint missing NUL terminator");`  
        `}`  
        `#[cfg(target_os = "plan9")]`  
        ``// SAFETY: `mountpoint_cstr` and `empty` are valid NUL-terminated byte slices.``  
        `unsafe {`  
            `let empty = b"\0";`  
            `if mount(fd, -1, mountpoint_cstr.as_ptr(), flags, empty.as_ptr()) < 0 {`  
                `return Err("sys_mount on /mnt/factotum failed");`  
            `}`  
        `}`  
        `#[cfg(not(target_os = "plan9"))]`  
        `let _ = (fd, flags);`  
        `Ok(())`  
    `}`  
`}`

`mod server {`  
    `#![forbid(unsafe_code)]`

    `use std::collections::HashMap;`  
    `use std::fs::{File, OpenOptions};`  
    `use std::io::{Read, Write};`

    `use crypto::lane::{AeadPrimitives, ScrubBytes};`  
    `use crypto::noise_ik::Dh25519;`

    `use crate::rpc::{KeyRing, RpcState};`

    `const MAX_LOCAL_MSIZE: u32 = 8192;`  
    `const NOTAG: u16 = 0xFFFF;`

    `const QTDIR: u8 = 0x80;`  
    `const QTFILE: u8 = 0x00;`  
    `const DMDIR: u32 = 0x8000_0000;`

    `const QROOT: u64    = 0;`  
    `const QCTL: u64     = 1;`  
    `const QRPC: u64     = 2;`  
    `const QPROTO: u64   = 3;`  
    `const QCONFIRM: u64 = 4;`  
    `const QNEEDKEY: u64 = 5;`

    `#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
    `struct Qid {`  
        `qtype: u8,`  
        `vers: u32,`  
        `path: u64,`  
    `}`

    `impl Qid {`  
        `fn encode(&self, out: &mut Vec<u8>) {`  
            `out.push(self.qtype);`  
            `out.extend_from_slice(&self.vers.to_le_bytes());`  
            `out.extend_from_slice(&self.path.to_le_bytes());`  
        `}`  
    `}`

    `struct FidNode {`  
        `qid: Qid,`  
        `open_mode: Option<u8>,`  
        `rpc_session: Option<RpcState>,`  
    `}`

    `pub struct FactotumServer<C: AeadPrimitives, D: Dh25519> {`  
        `crypto: C,`  
        `dh: D,`  
        `keyring: KeyRing,`  
        `fids: HashMap<u32, FidNode>,`  
        `msize: u32,`  
    `}`

    `impl<C: AeadPrimitives, D: Dh25519> FactotumServer<C, D> {`  
        `pub fn new(crypto: C, dh: D, keyring: KeyRing) -> Self {`  
            `Self {`  
                `crypto,`  
                `dh,`  
                `keyring,`  
                `fids: HashMap::new(),`  
                `msize: MAX_LOCAL_MSIZE,`  
            `}`  
        `}`

        `pub fn serve_pipe_loop(&mut self, mut srv_pipe: File) -> std::io::Result<()> {`  
            `let mut rx_buf = vec![0u8; MAX_LOCAL_MSIZE as usize];`  
            `let mut tx_buf = Vec::with_capacity(MAX_LOCAL_MSIZE as usize);`

            `loop {`  
                `let n = srv_pipe.read(&mut rx_buf)?;`  
                `if n == 0 {`  
                    `break;`  
                `}`  
                `if n < 7 {`  
                    `continue;`  
                `}`  
                `let msg_size = u32::from_le_bytes([rx_buf[0], rx_buf[1], rx_buf[2], rx_buf[3]]) as usize;`  
                `if msg_size > n || msg_size < 7 {`  
                    `continue;`  
                `}`  
                `let msg_type = rx_buf[4];`  
                `let tag = u16::from_le_bytes([rx_buf[5], rx_buf[6]]);`  
                `let body = &rx_buf[7..msg_size];`

                `tx_buf.clear();`  
                `self.dispatch_9p(msg_type, tag, body, &mut tx_buf);`  
                `srv_pipe.write_all(&tx_buf)?;`  
            `}`  
            `Ok(())`  
        `}`

        `fn dispatch_9p(&mut self, msg_type: u8, tag: u16, body: &[u8], out: &mut Vec<u8>) {`  
            `let res = match msg_type {`  
                `100 => self.handle_version(tag, body, out),`  
                `102 => Err("factotum: local mount requires no Tauth"),`  
                `104 => self.handle_attach(tag, body, out),`  
                `108 => Ok(Self::begin_reply(109, tag, out)),`  
                `110 => self.handle_walk(tag, body, out),`  
                `112 => self.handle_open(tag, body, out),`  
                `116 => self.handle_read(tag, body, out),`  
                `118 => self.handle_write(tag, body, out),`  
                `120 => self.handle_clunk(tag, body, out),`  
                `124 => self.handle_stat(tag, body, out),`  
                `_ => Err("unsupported 9P2000 operation on /mnt/factotum"),`  
            `};`

            `match res {`  
                `Ok(hdr_pos) => Self::finish_reply(hdr_pos, out),`  
                `Err(emsg) => {`  
                    `out.clear();`  
                    `let pos = Self::begin_reply(107, tag, out);`  
                    `Self::put_str(emsg, out);`  
                    `Self::finish_reply(pos, out);`  
                `}`  
            `}`  
        `}`

        `fn handle_version(&mut self, tag: u16, body: &[u8], out: &mut Vec<u8>) -> Result<usize, &'static str> {`  
            `if tag != NOTAG || body.len() < 6 {`  
                `return Err("malformed Tversion");`  
            `}`  
            `let req_msize = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);`  
            `let (ver, _) = Self::get_str(&body[4..])?;`  
            `self.msize = req_msize.clamp(256, MAX_LOCAL_MSIZE);`  
            `self.fids.clear();`

            `let reply_ver = if ver.starts_with("9P2000") { "9P2000" } else { "unknown" };`  
            `let pos = Self::begin_reply(101, tag, out);`  
            `out.extend_from_slice(&self.msize.to_le_bytes());`  
            `Self::put_str(reply_ver, out);`  
            `Ok(pos)`  
        `}`

        `fn handle_attach(&mut self, tag: u16, body: &[u8], out: &mut Vec<u8>) -> Result<usize, &'static str> {`  
            `if body.len() < 8 {`  
                `return Err("malformed Tattach");`  
            `}`  
            `let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);`  
            `if self.fids.contains_key(&fid) {`  
                `return Err("fid already in use");`  
            `}`  
            `let root_qid = Self::qid_for(QROOT);`  
            `self.fids.insert(fid, FidNode { qid: root_qid, open_mode: None, rpc_session: None });`

            `let pos = Self::begin_reply(105, tag, out);`  
            `root_qid.encode(out);`  
            `Ok(pos)`  
        `}`

        `fn handle_walk(&mut self, tag: u16, body: &[u8], out: &mut Vec<u8>) -> Result<usize, &'static str> {`  
            `if body.len() < 10 {`  
                `return Err("malformed Twalk");`  
            `}`  
            `let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);`  
            `let newfid = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);`  
            `let nwname = u16::from_le_bytes([body[8], body[9]]) as usize;`

            `let start_node = self.fids.get(&fid).ok_or("unknown fid")?;`  
            `if start_node.open_mode.is_some() {`  
                `return Err("cannot walk an open fid");`  
            `}`  
            `if newfid != fid && self.fids.contains_key(&newfid) {`  
                `return Err("newfid already in use");`  
            `}`

            `let mut cur_qid = start_node.qid;`  
            `let mut rest = &body[10..];`  
            `let mut wqids = Vec::with_capacity(nwname);`

            `for _ in 0..nwname {`  
                `let (name, tail) = Self::get_str(rest)?;`  
                `rest = tail;`  
                `match (cur_qid.path, name) {`  
                    `(_, "..") | (QROOT, ".") => cur_qid = Self::qid_for(QROOT),`  
                    `(QROOT, "ctl")     => cur_qid = Self::qid_for(QCTL),`  
                    `(QROOT, "rpc")     => cur_qid = Self::qid_for(QRPC),`  
                    `(QROOT, "proto")   => cur_qid = Self::qid_for(QPROTO),`  
                    `(QROOT, "confirm") => cur_qid = Self::qid_for(QCONFIRM),`  
                    `(QROOT, "needkey") => cur_qid = Self::qid_for(QNEEDKEY),`  
                    `_ => break,`  
                `}`  
                `wqids.push(cur_qid);`  
            `}`

            `if nwname > 0 && wqids.is_empty() {`  
                `return Err("file does not exist");`  
            `}`  
            `if wqids.len() == nwname {`  
                `self.fids.insert(newfid, FidNode {`  
                    `qid: cur_qid,`  
                    `open_mode: None,`  
                    `rpc_session: None,`  
                `});`  
            `}`

            `let pos = Self::begin_reply(111, tag, out);`  
            `out.extend_from_slice(&(wqids.len() as u16).to_le_bytes());`  
            `for q in &wqids {`  
                `q.encode(out);`  
            `}`  
            `Ok(pos)`  
        `}`

        `fn handle_open(&mut self, tag: u16, body: &[u8], out: &mut Vec<u8>) -> Result<usize, &'static str> {`  
            `if body.len() < 5 {`  
                `return Err("malformed Topen");`  
            `}`  
            `let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);`  
            `let mode = body[4];`  
            `let node = self.fids.get_mut(&fid).ok_or("unknown fid")?;`  
            `if node.open_mode.is_some() {`  
                `return Err("fid already open");`  
            `}`  
            `if node.qid.path == QRPC {`  
                `node.rpc_session = Some(RpcState::Unconfigured);`  
            `}`  
            `node.open_mode = Some(mode);`

            `let iounit = self.msize.saturating_sub(24);`  
            `let pos = Self::begin_reply(113, tag, out);`  
            `node.qid.encode(out);`  
            `out.extend_from_slice(&iounit.to_le_bytes());`  
            `Ok(pos)`  
        `}`

        `fn handle_read(&mut self, tag: u16, body: &[u8], out: &mut Vec<u8>) -> Result<usize, &'static str> {`  
            `if body.len() < 16 {`  
                `return Err("malformed Tread");`  
            `}`  
            `let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);`  
            `let offset = u64::from_le_bytes([`  
                `body[4], body[5], body[6], body[7], body[8], body[9], body[10], body[11],`  
            `]) as usize;`  
            `let count = u32::from_le_bytes([body[12], body[13], body[14], body[15]]) as usize;`  
            `let max_chunk = count.min((self.msize as usize).saturating_sub(11));`

            `let node = self.fids.get_mut(&fid).ok_or("unknown fid")?;`  
            `if node.open_mode.is_none() {`  
                `return Err("fid not open");`  
            `}`

            `let pos = Self::begin_reply(117, tag, out);`  
            `match node.qid.path {`  
                `QROOT => {`  
                    `let mut dir_bytes = Vec::new();`  
                    `for path in [QCTL, QRPC, QPROTO, QCONFIRM, QNEEDKEY] {`  
                        `Self::encode_stat(path, &mut dir_bytes);`  
                    `}`  
                    `let slice = Self::slice_at(&dir_bytes, offset, max_chunk);`  
                    `out.extend_from_slice(&(slice.len() as u32).to_le_bytes());`  
                    `out.extend_from_slice(slice);`  
                `}`  
                `QCTL => {`  
                    `let listing = self.keyring.format_sanitized_ctl_listing();`  
                    `let slice = Self::slice_at(listing.as_bytes(), offset, max_chunk);`  
                    `out.extend_from_slice(&(slice.len() as u32).to_le_bytes());`  
                    `out.extend_from_slice(slice);`  
                `}`  
                `QPROTO => {`  
                    `let protos = b"noise_ik\n";`  
                    `let slice = Self::slice_at(protos, offset, max_chunk);`  
                    `out.extend_from_slice(&(slice.len() as u32).to_le_bytes());`  
                    `out.extend_from_slice(slice);`  
                `}`  
                `QRPC => {`  
                    `let rpc = node.rpc_session.as_mut().ok_or("missing rpc state")?;`  
                    `let mut scratch = ScrubBytes::new([0u8; 256]);`  
                    `let mut raw = *scratch.expose();`  
                    `let n = rpc.handle_rpc_read(&mut raw).min(max_chunk);`  
                    `out.extend_from_slice(&(n as u32).to_le_bytes());`  
                    `out.extend_from_slice(&raw[..n]);`  
                    `for b in &mut raw {`  
                        `*b = 0;`  
                    `}`  
                    `scratch.scrub();`  
                `}`  
                `QCONFIRM | QNEEDKEY => {`  
                    `out.extend_from_slice(&0u32.to_le_bytes());`  
                `}`  
                `_ => return Err("unknown qid"),`  
            `}`  
            `Ok(pos)`  
        `}`

        `fn handle_write(&mut self, tag: u16, body: &[u8], out: &mut Vec<u8>) -> Result<usize, &'static str> {`  
            `if body.len() < 16 {`  
                `return Err("malformed Twrite");`  
            `}`  
            `let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);`  
            `let count = u32::from_le_bytes([body[12], body[13], body[14], body[15]]) as usize;`  
            `if body.len() < 16 + count {`  
                `return Err("truncated Twrite data");`  
            `}`  
            `let data = &body[16..16 + count];`

            `let node = self.fids.get_mut(&fid).ok_or("unknown fid")?;`  
            `if node.open_mode.is_none() {`  
                `return Err("fid not open");`  
            `}`

            `match node.qid.path {`  
                `QCTL => {`  
                    `self.keyring.apply_ctl_command(&self.crypto, &self.dh, data)?;`  
                `}`  
                `QRPC => {`  
                    `let rpc = node.rpc_session.as_mut().ok_or("missing rpc state")?;`  
                    `let _status = rpc.handle_rpc_write(&self.crypto, &self.dh, &mut self.keyring, data);`  
                `}`  
                `_ => return Err("write prohibited on read-only file"),`  
            `}`

            `let pos = Self::begin_reply(119, tag, out);`  
            `out.extend_from_slice(&(count as u32).to_le_bytes());`  
            `Ok(pos)`  
        `}`

        `fn handle_clunk(&mut self, tag: u16, body: &[u8], out: &mut Vec<u8>) -> Result<usize, &'static str> {`  
            `if body.len() < 4 {`  
                `return Err("malformed Tclunk");`  
            `}`  
            `let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);`  
            `let _dropped = self.fids.remove(&fid).ok_or("unknown fid")?;`  
            `Ok(Self::begin_reply(121, tag, out))`  
        `}`

        `fn handle_stat(&mut self, tag: u16, body: &[u8], out: &mut Vec<u8>) -> Result<usize, &'static str> {`  
            `if body.len() < 4 {`  
                `return Err("malformed Tstat");`  
            `}`  
            `let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);`  
            `let node = self.fids.get(&fid).ok_or("unknown fid")?;`

            `let mut stat_buf = Vec::with_capacity(64);`  
            `Self::encode_stat(node.qid.path, &mut stat_buf);`

            `let pos = Self::begin_reply(125, tag, out);`  
            `out.extend_from_slice(&(stat_buf.len() as u16).to_le_bytes());`  
            `out.extend_from_slice(&stat_buf);`  
            `Ok(pos)`  
        `}`

        `fn qid_for(path: u64) -> Qid {`  
            `let qtype = if path == QROOT { QTDIR } else { QTFILE };`  
            `Qid { qtype, vers: 0, path }`  
        `}`

        `fn meta_for(path: u64) -> (&'static str, u32) {`  
            `match path {`  
                `QROOT    => ("factotum", DMDIR | 0o555),`  
                `QCTL     => ("ctl",      0o600),`  
                `QRPC     => ("rpc",      0o600),`  
                `QPROTO   => ("proto",    0o444),`  
                `QCONFIRM => ("confirm",  0o600),`  
                `_        => ("needkey",  0o400),`  
            `}`  
        `}`

        `fn encode_stat(path: u64, out: &mut Vec<u8>) {`  
            `let (name, mode) = Self::meta_for(path);`  
            `let qid = Self::qid_for(path);`  
            `let start = out.len();`  
            `out.extend_from_slice(&0u16.to_le_bytes());`  
            `out.extend_from_slice(&0u16.to_le_bytes());`  
            `out.extend_from_slice(&0u32.to_le_bytes());`  
            `qid.encode(out);`  
            `out.extend_from_slice(&mode.to_le_bytes());`  
            `out.extend_from_slice(&0u32.to_le_bytes());`  
            `out.extend_from_slice(&0u32.to_le_bytes());`  
            `out.extend_from_slice(&0u64.to_le_bytes());`  
            `Self::put_str(name, out);`  
            `Self::put_str("glenda", out);`  
            `Self::put_str("glenda", out);`  
            `Self::put_str("glenda", out);`  
            `let stat_body_len = (out.len() - start - 2) as u16;`  
            `out[start..start + 2].copy_from_slice(&stat_body_len.to_le_bytes());`  
        `}`

        `fn slice_at(data: &[u8], offset: usize, count: usize) -> &[u8] {`  
            `if offset >= data.len() {`  
                `return &[];`  
            `}`  
            `let end = (offset + count).min(data.len());`  
            `&data[offset..end]`  
        `}`

        `fn begin_reply(msg_type: u8, tag: u16, out: &mut Vec<u8>) -> usize {`  
            `let pos = out.len();`  
            `out.extend_from_slice(&0u32.to_le_bytes());`  
            `out.push(msg_type);`  
            `out.extend_from_slice(&tag.to_le_bytes());`  
            `pos`  
        `}`

        `fn finish_reply(pos: usize, out: &mut Vec<u8>) {`  
            `let len = (out.len() - pos) as u32;`  
            `out[pos..pos + 4].copy_from_slice(&len.to_le_bytes());`  
        `}`

        `fn get_str(buf: &[u8]) -> Result<(&str, &[u8]), &'static str> {`  
            `if buf.len() < 2 {`  
                `return Err("truncated string length");`  
            `}`  
            `let slen = u16::from_le_bytes([buf[0], buf[1]]) as usize;`  
            `if buf.len() < 2 + slen {`  
                `return Err("truncated string body");`  
            `}`  
            `let s = core::str::from_utf8(&buf[2..2 + slen]).map_err(|_| "invalid utf-8")?;`  
            `Ok((s, &buf[2 + slen..]))`  
        `}`

        `fn put_str(s: &str, out: &mut Vec<u8>) {`  
            `out.extend_from_slice(&(s.len() as u16).to_le_bytes());`  
            `out.extend_from_slice(s.as_bytes());`  
        `}`  
    `}`

    `pub fn harden_process_ctl() -> std::io::Result<()> {`  
        `let mut ctl = OpenOptions::new().write(true).open("/proc/self/ctl")?;`  
        `ctl.write_all(b"noswap\n")?;`  
        `ctl.write_all(b"private\n")?;`  
        `Ok(())`  
    `}`

    `pub fn post_service_fd(srv_path: &str, client_fd: i32) -> std::io::Result<()> {`  
        `let mut srv = OpenOptions::new()`  
            `.write(true)`  
            `.create_new(true)`  
            `.open(srv_path)?;`  
        `write!(srv, "{}", client_fd)`  
    `}`  
`}`

`fn main() -> Result<(), Box<dyn std::error::Error>> {`  
    `let _ = server::harden_process_ctl();`  
    `pal::harden_namespace()?;`

    `let srv_end = std::fs::OpenOptions::new().read(true).write(true).open("#|/data")?;`  
    `let cli_end = std::fs::OpenOptions::new().read(true).write(true).open("#|/data1")?;`

    `#[cfg(target_os = "plan9")]`  
    `let cli_fd: i32 = {`  
        `use std::os::fd::AsRawFd;`  
        `cli_end.as_raw_fd()`  
    `};`  
    `#[cfg(not(target_os = "plan9"))]`  
    `let cli_fd: i32 = 4;`

    `let _ = server::post_service_fd("/srv/factotum", cli_fd);`  
    `pal::sys_mount_fd(cli_fd, b"/mnt/factotum\0", pal::MREPL)?;`  
    `drop(cli_end);`

    `let crypto = crypto::DefaultAeadPrimitives;`  
    `let dh = crypto::DefaultX25519;`  
    `let keyring = rpc::KeyRing::new_from_dev_random(&crypto)?;`

    `let mut daemon = server::FactotumServer::new(crypto, dh, keyring);`  
    `daemon.serve_pipe_loop(srv_end)?;`  
    `Ok(())`  
`}`

## **10\. Client Handshake & Re-Key Driver (port/src/devmnt.rs)**

`#![no_std]`  
`#![forbid(unsafe_code)]`

`use crypto::lane::{AeadPrimitives, Direction, MeshLane, ScrubBytes};`  
`use crypto::noise_ik::{MSG1_LEN, MSG2_LEN};`

`use crate::mesh_mux::{MeshSessionMux, VerifiedHeader};`  
`use crate::wire_aead::{`  
    `FrameFlags, Opcode, StatefulHandle, WireError, AFID_REKEY, NOFID, NOTAG,`  
`};`  
`use crate::wire_tlv::TlvWriter;`

`const DIALECT_AEAD: &[u8] = b"9P2000.aead";`  
`const BOOTSTRAP_TAG: u16 = 1;`  
`const BOOTSTRAP_AFID: u32 = 1;`  
`const ROOT_FID: u32 = 2;`

`const FACTOTUM_DONE_LEN: usize = 5 + 32 + 32 + 16;`  
`const TREKEY_BODY_LEN: usize = 1 + 4 + 32;`

`const REKEY_KIND_MARKER: u8 = 1;`  
`const REKEY_KIND_ACK: u8    = 2;`

`pub trait TranscriptHasher {`  
    `fn new() -> Self;`  
    `fn update(&mut self, bytes: &[u8]);`  
    `fn finalize(self) -> [u8; 32];`  
`}`

`pub trait FactotumRpcChan {`  
    `fn rpc_write(&mut self, data: &[u8]) -> Result<usize, MntAuthError>;`  
    `fn rpc_read(&mut self, out: &mut [u8]) -> Result<usize, MntAuthError>;`  
    `fn rpc_clunk(&mut self);`  
`}`

`#[derive(Copy, Clone, Debug, Eq, PartialEq)]`  
`pub enum MntAuthError {`  
    `Wire(WireError),`  
    `FactotumUnavailable,`  
    `FactotumNeedKey,`  
    `FactotumRejected,`  
    `VersionDowngradeRejected,`  
    `UnexpectedReplyOpcode(u8),`  
    `MalformedPlainFrame,`  
    `RekeyConfirmTimeout,`  
`}`

`impl From<WireError> for MntAuthError {`  
    `fn from(e: WireError) -> Self {`  
        `Self::Wire(e)`  
    `}`  
`}`

`pub struct MountedSession {`  
    `pub mux: MeshSessionMux,`  
    `pub cap_token: [u8; 32],`  
    `pub peer_node_id: [u8; 16],`  
    `pub server_epoch: u16,`  
    `pub root_handle: StatefulHandle,`  
`}`

`enum BootstrapStep<H: TranscriptHasher> {`  
    `SendTversion { hasher: H },`  
    `RecvRversion { hasher: H },`  
    `SendTauth { hasher: H, negotiated_msize: u32 },`  
    `RecvRauth { hasher: H, negotiated_msize: u32, msg1: [u8; MSG1_LEN] },`  
    `SendMsg1 { hasher: H, negotiated_msize: u32, msg1: [u8; MSG1_LEN] },`  
    `RecvRwriteMsg1 { hasher: H, negotiated_msize: u32 },`  
    `SendTreadMsg2 { hasher: H, negotiated_msize: u32 },`  
    `RecvRreadMsg2 { hasher: H, negotiated_msize: u32 },`  
    `SendSealedTattach {`  
        `mux: MeshSessionMux,`  
        `cap_token: [u8; 32],`  
        `peer_node_id: [u8; 16],`  
    `},`  
    `RecvSealedRattach {`  
        `mux: MeshSessionMux,`  
        `cap_token: [u8; 32],`  
        `peer_node_id: [u8; 16],`  
    `},`  
    `Complete,`  
`}`

`pub struct ClientBootstrapDriver<H: TranscriptHasher> {`  
    `step: BootstrapStep<H>,`  
    `requested_msize: u32,`  
    `datagram_mesh: bool,`  
    `advertised_epoch: u16,`  
`}`

`impl<H: TranscriptHasher> ClientBootstrapDriver<H> {`  
    `pub fn start<F: FactotumRpcChan>(`  
        `rpc: &mut F,`  
        `peer_node_id: &[u8; 16],`  
        `requested_msize: u32,`  
        `datagram_mesh: bool,`  
    `) -> Result<Self, MntAuthError> {`  
        `let node_hex = encode_hex_16(peer_node_id);`  
        `let mut start_cmd = [0u8; 79];`  
        `let prefix = b"start proto=noise_ik role=client dom=mesh node=";`  
        `start_cmd[..prefix.len()].copy_from_slice(prefix);`  
        `start_cmd[prefix.len()..].copy_from_slice(&node_hex);`

        `rpc.rpc_write(&start_cmd)?;`  
        `let mut status = [0u8; 32];`  
        `let n = rpc.rpc_read(&mut status)?;`  
        `if status[..n].starts_with(b"needkey") {`  
            `return Err(MntAuthError::FactotumNeedKey);`  
        `}`  
        `if &status[..n] != b"ok" {`  
            `return Err(MntAuthError::FactotumRejected);`  
        `}`

        `Ok(Self {`  
            `step: BootstrapStep::SendTversion { hasher: H::new() },`  
            `requested_msize,`  
            `datagram_mesh,`  
            `advertised_epoch: 0,`  
        `})`  
    `}`

    `pub fn poll_outbound<C: AeadPrimitives, F: FactotumRpcChan>(`  
        `&mut self,`  
        `crypto: &C,`  
        `rpc: &mut F,`  
        `uname: &str,`  
        `aname: &str,`  
        `tx_buf: &mut [u8],`  
    `) -> Result<usize, MntAuthError> {`  
        `let prev = core::mem::replace(&mut self.step, BootstrapStep::Complete);`  
        `match prev {`  
            `BootstrapStep::SendTversion { mut hasher } => {`  
                `let n = encode_plain_version(100, self.requested_msize, DIALECT_AEAD, tx_buf)?;`  
                `hasher.update(&tx_buf[..n]);`  
                `self.step = BootstrapStep::RecvRversion { hasher };`  
                `Ok(n)`  
            `}`  
            `BootstrapStep::SendTauth { mut hasher, negotiated_msize } => {`  
                `let n = encode_plain_tauth(BOOTSTRAP_TAG, BOOTSTRAP_AFID, uname, aname, tx_buf)?;`  
                `hasher.update(&tx_buf[..n]);`

                `let mut rpc_buf = [0u8; 6 + MSG1_LEN];`  
                `let rn = rpc.rpc_read(&mut rpc_buf)?;`  
                `if rn != 6 + MSG1_LEN || !rpc_buf.starts_with(b"write ") {`  
                    `return Err(MntAuthError::FactotumRejected);`  
                `}`  
                `let mut msg1 = [0u8; MSG1_LEN];`  
                `msg1.copy_from_slice(&rpc_buf[6..]);`

                `self.step = BootstrapStep::RecvRauth { hasher, negotiated_msize, msg1 };`  
                `Ok(n)`  
            `}`  
            `BootstrapStep::SendMsg1 { mut hasher, negotiated_msize, msg1 } => {`  
                `let n = encode_plain_twrite(BOOTSTRAP_TAG, BOOTSTRAP_AFID, 0, &msg1, tx_buf)?;`  
                `hasher.update(&tx_buf[..n]);`  
                `self.step = BootstrapStep::RecvRwriteMsg1 { hasher, negotiated_msize };`  
                `Ok(n)`  
            `}`  
            `BootstrapStep::SendTreadMsg2 { mut hasher, negotiated_msize } => {`  
                `let n = encode_plain_tread(BOOTSTRAP_TAG, BOOTSTRAP_AFID, 0, MSG2_LEN as u32, tx_buf)?;`  
                `hasher.update(&tx_buf[..n]);`  
                `self.step = BootstrapStep::RecvRreadMsg2 { hasher, negotiated_msize };`  
                `Ok(n)`  
            `}`  
            `BootstrapStep::SendSealedTattach { mut mux, cap_token, peer_node_id } => {`  
                `let mut tlv_buf = [0u8; 40];`  
                `let mut writer = TlvWriter::new(&mut tlv_buf);`  
                `writer.push_cap_token(&cap_token)?;`  
                `let (ext_mask, ext_len) = writer.finish();`

                `let hdr_total = 28 + (ext_len as usize) + 16;`  
                `let body_len = encode_attach_body(ROOT_FID, NOFID, uname, aname, &mut tx_buf[hdr_total..])?;`

                `let total = mux.seal_in_place(`  
                    `crypto,`  
                    `MeshLane::Metadata,`  
                    `Opcode::Tattach,`  
                    `BOOTSTRAP_TAG,`  
                    `FrameFlags::default(),`  
                    `[0u8; 8],`  
                    `ext_mask,`  
                    `&tlv_buf[..ext_len as usize],`  
                    `0,`  
                    `body_len,`  
                    `tx_buf,`  
                `)?;`  
                `self.step = BootstrapStep::RecvSealedRattach { mux, cap_token, peer_node_id };`  
                `Ok(total)`  
            `}`  
            `other => {`  
                `self.step = other;`  
                `Ok(0)`  
            `}`  
        `}`  
    `}`

    `pub fn on_inbound<C: AeadPrimitives, F: FactotumRpcChan>(`  
        `&mut self,`  
        `crypto: &C,`  
        `rpc: &mut F,`  
        `rx_frame: &mut [u8],`  
    `) -> Result<Option<MountedSession>, MntAuthError> {`  
        `let prev = core::mem::replace(&mut self.step, BootstrapStep::Complete);`  
        `match prev {`  
            `BootstrapStep::RecvRversion { mut hasher } => {`  
                `let (op, _tag, body) = parse_plain_header(rx_frame)?;`  
                `if op != 101 {`  
                    `return Err(MntAuthError::UnexpectedReplyOpcode(op));`  
                `}`  
                `if body.len() < 6 {`  
                    `return Err(MntAuthError::MalformedPlainFrame);`  
                `}`  
                `let srv_msize = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);`  
                `let ver_len = u16::from_le_bytes([body[4], body[5]]) as usize;`  
                `if body.len() < 6 + ver_len || &body[6..6 + ver_len] != DIALECT_AEAD {`  
                    `return Err(MntAuthError::VersionDowngradeRejected);`  
                `}`  
                `let tail = &body[6 + ver_len..];`  
                `let advertised_epoch = match tail.len() {`  
                    `0 => 0u16,`  
                    `2 => u16::from_le_bytes([tail[0], tail[1]]),`  
                    `_ => return Err(MntAuthError::MalformedPlainFrame),`  
                `};`  
                `self.advertised_epoch = advertised_epoch;`  
                `hasher.update(rx_frame);`  
                `self.step = BootstrapStep::SendTauth {`  
                    `hasher,`  
                    `negotiated_msize: srv_msize.min(self.requested_msize),`  
                `};`  
                `Ok(None)`  
            `}`  
            `BootstrapStep::RecvRauth { mut hasher, negotiated_msize, msg1 } => {`  
                `let (op, _tag, _body) = parse_plain_header(rx_frame)?;`  
                `if op != 103 {`  
                    `return Err(MntAuthError::UnexpectedReplyOpcode(op));`  
                `}`  
                `hasher.update(rx_frame);`  
                `self.step = BootstrapStep::SendMsg1 { hasher, negotiated_msize, msg1 };`  
                `Ok(None)`  
            `}`  
            `BootstrapStep::RecvRwriteMsg1 { mut hasher, negotiated_msize } => {`  
                `let (op, _tag, body) = parse_plain_header(rx_frame)?;`  
                `if op != 119 || body.len() < 4 {`  
                    `return Err(MntAuthError::UnexpectedReplyOpcode(op));`  
                `}`  
                `let written = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;`  
                `if written != MSG1_LEN {`  
                    `return Err(MntAuthError::MalformedPlainFrame);`  
                `}`  
                `hasher.update(rx_frame);`  
                `self.step = BootstrapStep::SendTreadMsg2 { hasher, negotiated_msize };`  
                `Ok(None)`  
            `}`  
            `BootstrapStep::RecvRreadMsg2 { mut hasher, negotiated_msize } => {`  
                `let (op, _tag, body) = parse_plain_header(rx_frame)?;`  
                `if op != 117 || body.len() < 4 + MSG2_LEN {`  
                    `return Err(MntAuthError::UnexpectedReplyOpcode(op));`  
                `}`  
                `let count = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;`  
                `if count != MSG2_LEN {`  
                    `return Err(MntAuthError::MalformedPlainFrame);`  
                `}`  
                `hasher.update(rx_frame);`

                `let mut write_cmd = [0u8; 6 + MSG2_LEN];`  
                `write_cmd[..6].copy_from_slice(b"write ");`  
                `write_cmd[6..].copy_from_slice(&body[4..4 + MSG2_LEN]);`  
                `rpc.rpc_write(&write_cmd)?;`

                `let mut done_raw = [0u8; FACTOTUM_DONE_LEN];`  
                `let dn = rpc.rpc_read(&mut done_raw)?;`  
                `rpc.rpc_clunk();`  
                `if dn != FACTOTUM_DONE_LEN || !done_raw.starts_with(b"done ") {`  
                    `for b in &mut done_raw { *b = 0; }`  
                    `return Err(MntAuthError::FactotumRejected);`  
                `}`

                `let mut s_tmp = [0u8; 32];`  
                `s_tmp.copy_from_slice(&done_raw[5..37]);`  
                `let mut s_session = ScrubBytes::new(s_tmp);`  
                `for b in &mut s_tmp { *b = 0; }`

                `let mut cap_token = [0u8; 32];`  
                `let mut peer_node_id = [0u8; 16];`  
                `cap_token.copy_from_slice(&done_raw[37..69]);`  
                `peer_node_id.copy_from_slice(&done_raw[69..85]);`  
                `for b in &mut done_raw { *b = 0; }`  
                `core::hint::black_box(&done_raw);`

                `let h0 = hasher.finalize();`  
                `let mux = MeshSessionMux::bootstrap(`  
                    `crypto,`  
                    `Direction::ClientToServer,`  
                    `Direction::ServerToClient,`  
                    `h0,`  
                    `s_session.expose(),`  
                    `negotiated_msize,`  
                    `self.datagram_mesh,`  
                `);`  
                `s_session.scrub();`

                `self.step = BootstrapStep::SendSealedTattach { mux, cap_token, peer_node_id };`  
                `Ok(None)`  
            `}`  
            `BootstrapStep::RecvSealedRattach { mut mux, cap_token, peer_node_id } => {`  
                `let verified = mux.verify_header_stage(crypto, MeshLane::Metadata, rx_frame)?;`  
                `mux.finalize_ingress_packet(crypto, MeshLane::Metadata, &verified, rx_frame, true, 0)?;`

                `if verified.header.msg_type != Opcode::Rattach as u8 || verified.ciphertext_len < 21 {`  
                    `return Err(MntAuthError::UnexpectedReplyOpcode(verified.header.msg_type));`  
                `}`  
                `let pt = &rx_frame[verified.ciphertext_offset..verified.ciphertext_offset + verified.ciphertext_len];`  
                `let mut raw_h = [0u8; 8];`  
                `raw_h.copy_from_slice(&pt[13..21]);`  
                `let root_handle = StatefulHandle::from_wire(raw_h)?;`

                `self.step = BootstrapStep::Complete;`  
                `Ok(Some(MountedSession {`  
                    `mux,`  
                    `cap_token,`  
                    `peer_node_id,`  
                    `server_epoch: root_handle.epoch,`  
                    `root_handle,`  
                `}))`  
            `}`  
            `other => {`  
                `self.step = other;`  
                `Err(MntAuthError::MalformedPlainFrame)`  
            `}`  
        `}`  
    `}`  
`}`

`pub enum InBandRekeyDriver<H: TranscriptHasher> {`  
    `Idle,`  
    `AwaitRauth { hasher: H, msg1: [u8; MSG1_LEN] },`  
    `AwaitRwriteMsg1 { hasher: H },`  
    `AwaitRreadMsg2 { hasher: H },`  
    `DrainDatagramLanes {`  
        `next_transcript: [u8; 32],`  
        `new_secret: ScrubBytes<32>,`  
    `},`  
    `AwaitRekeyAck,`  
`}`

`impl<H: TranscriptHasher> InBandRekeyDriver<H> {`  
    `pub fn begin_rekey<C: AeadPrimitives, F: FactotumRpcChan>(`  
        `&mut self,`  
        `crypto: &C,`  
        `mux: &mut MeshSessionMux,`  
        `rpc: &mut F,`  
        `peer_node_id: &[u8; 16],`  
        `uname: &str,`  
        `aname: &str,`  
        `tx_buf: &mut [u8],`  
    `) -> Result<usize, MntAuthError> {`  
        `let node_hex = encode_hex_16(peer_node_id);`  
        `let mut start_cmd = [0u8; 79];`  
        `let prefix = b"start proto=noise_ik role=client dom=mesh node=";`  
        `start_cmd[..prefix.len()].copy_from_slice(prefix);`  
        `start_cmd[prefix.len()..].copy_from_slice(&node_hex);`

        `rpc.rpc_write(&start_cmd)?;`  
        `let mut ok_buf = [0u8; 16];`  
        `let n = rpc.rpc_read(&mut ok_buf)?;`  
        `if &ok_buf[..n] != b"ok" {`  
            `return Err(MntAuthError::FactotumRejected);`  
        `}`

        `let mut rpc_msg1 = [0u8; 6 + MSG1_LEN];`  
        `let rn = rpc.rpc_read(&mut rpc_msg1)?;`  
        `if rn != 6 + MSG1_LEN || !rpc_msg1.starts_with(b"write ") {`  
            `return Err(MntAuthError::FactotumRejected);`  
        `}`  
        `let mut msg1 = [0u8; MSG1_LEN];`  
        `msg1.copy_from_slice(&rpc_msg1[6..]);`

        `let mut hasher = H::new();`  
        `hasher.update(&mux.transcript_hash);`

        `let hdr_off = 28 + 16;`  
        `let body_len = encode_tauth_body(AFID_REKEY, uname, aname, &mut tx_buf[hdr_off..])?;`  
        `absorb_standard_rekey_frame(&mut hasher, Opcode::Tauth as u8, &tx_buf[hdr_off..hdr_off + body_len]);`

        `let sealed_len = mux.seal_in_place(`  
            `crypto,`  
            `MeshLane::Control,`  
            `Opcode::Tauth,`  
            `NOTAG,`  
            `FrameFlags(FrameFlags::REKEY_EXCHANGE),`  
            `[0u8; 8],`  
            `0,`  
            `&[],`  
            `0,`  
            `body_len,`  
            `tx_buf,`  
        `)?;`

        `*self = Self::AwaitRauth { hasher, msg1 };`  
        `Ok(sealed_len)`  
    `}`

    `#[allow(clippy::too_many_arguments)]`  
    `pub fn step_notag_control<C: AeadPrimitives, F: FactotumRpcChan>(`  
        `&mut self,`  
        `crypto: &C,`  
        `mux: &mut MeshSessionMux,`  
        `rpc: &mut F,`  
        `verified: &VerifiedHeader,`  
        `decrypted_body: &[u8],`  
        `inflight_datagram_rpcs: usize,`  
        `now_ns: u64,`  
        `tx_out: &mut [u8],`  
    `) -> Result<usize, MntAuthError> {`  
        `let op = Opcode::from_u8(verified.header.msg_type)?;`

        `if op == Opcode::Trekey {`  
            `if decrypted_body.len() != TREKEY_BODY_LEN || decrypted_body[0] != REKEY_KIND_MARKER {`  
                `mux.zeroize_all();`  
                `return Err(MntAuthError::Wire(WireError::UnexpectedRekeyMessage));`  
            `}`  
            `let confirm = mux.on_peer_rekey_marker(crypto)?;`  
            `return Self::seal_rekey_control(`  
                `crypto,`  
                `mux,`  
                `Opcode::Rrekey,`  
                `REKEY_KIND_ACK,`  
                `mux.rx_gen,`  
                `&confirm,`  
                `tx_out,`  
            `);`  
        `}`

        `if op == Opcode::Rrekey {`  
            `if decrypted_body.len() != TREKEY_BODY_LEN || decrypted_body[0] != REKEY_KIND_ACK {`  
                `mux.zeroize_all();`  
                `return Err(MntAuthError::Wire(WireError::UnexpectedRekeyMessage));`  
            `}`  
            `let ack_gen = u32::from_le_bytes([`  
                `decrypted_body[1], decrypted_body[2], decrypted_body[3], decrypted_body[4],`  
            `]);`  
            `let mut confirm = [0u8; 32];`  
            `confirm.copy_from_slice(&decrypted_body[5..37]);`  
            `mux.on_peer_rekey_ack(crypto, ack_gen, &confirm)?;`  
            `*self = Self::Idle;`  
            `return Ok(0);`  
        `}`

        `let prev = core::mem::replace(self, Self::Idle);`  
        `match (prev, op) {`  
            `(Self::AwaitRauth { mut hasher, msg1 }, Opcode::Rauth) => {`  
                `absorb_standard_rekey_frame(&mut hasher, Opcode::Rauth as u8, decrypted_body);`

                `let mut std_body = [0u8; 16 + MSG1_LEN];`  
                `std_body[0..4].copy_from_slice(&AFID_REKEY.to_le_bytes());`  
                `std_body[4..12].copy_from_slice(&0u64.to_le_bytes());`  
                `std_body[12..16].copy_from_slice(&(MSG1_LEN as u32).to_le_bytes());`  
                `std_body[16..].copy_from_slice(&msg1);`  
                `absorb_standard_rekey_frame(&mut hasher, Opcode::Twrite as u8, &std_body);`

                `let hdr_off = 28 + 16;`  
                `tx_out[hdr_off..hdr_off + 8].copy_from_slice(&0u64.to_le_bytes());`  
                `tx_out[hdr_off + 8..hdr_off + 12].copy_from_slice(&(MSG1_LEN as u32).to_le_bytes());`  
                `tx_out[hdr_off + 12..hdr_off + 12 + MSG1_LEN].copy_from_slice(&msg1);`

                `let n = mux.seal_in_place(`  
                    `crypto,`  
                    `MeshLane::Control,`  
                    `Opcode::Twrite,`  
                    `NOTAG,`  
                    `FrameFlags(FrameFlags::REKEY_EXCHANGE),`  
                    `[0u8; 8],`  
                    `0,`  
                    `&[],`  
                    `12,`  
                    `12 + MSG1_LEN,`  
                    `tx_out,`  
                `)?;`  
                `*self = Self::AwaitRwriteMsg1 { hasher };`  
                `Ok(n)`  
            `}`  
            `(Self::AwaitRwriteMsg1 { mut hasher }, Opcode::Rwrite) => {`  
                `absorb_standard_rekey_frame(&mut hasher, Opcode::Rwrite as u8, decrypted_body);`

                `let hdr_off = 28 + 16;`  
                `tx_out[hdr_off..hdr_off + 4].copy_from_slice(&AFID_REKEY.to_le_bytes());`  
                `tx_out[hdr_off + 4..hdr_off + 12].copy_from_slice(&0u64.to_le_bytes());`  
                `tx_out[hdr_off + 12..hdr_off + 16].copy_from_slice(&(MSG2_LEN as u32).to_le_bytes());`  
                `absorb_standard_rekey_frame(`  
                    `&mut hasher,`  
                    `Opcode::Tread as u8,`  
                    `&tx_out[hdr_off..hdr_off + 16],`  
                `);`

                `let n = mux.seal_in_place(`  
                    `crypto,`  
                    `MeshLane::Control,`  
                    `Opcode::Tread,`  
                    `NOTAG,`  
                    `FrameFlags(FrameFlags::REKEY_EXCHANGE),`  
                    `[0u8; 8],`  
                    `0,`  
                    `&[],`  
                    `0,`  
                    `16,`  
                    `tx_out,`  
                `)?;`  
                `*self = Self::AwaitRreadMsg2 { hasher };`  
                `Ok(n)`  
            `}`  
            `(Self::AwaitRreadMsg2 { mut hasher }, Opcode::Rread) => {`  
                `if decrypted_body.len() != 4 + MSG2_LEN {`  
                    `mux.zeroize_all();`  
                    `return Err(MntAuthError::MalformedPlainFrame);`  
                `}`  
                `absorb_standard_rekey_frame(&mut hasher, Opcode::Rread as u8, decrypted_body);`

                `let mut cmd = [0u8; 6 + MSG2_LEN];`  
                `cmd[..6].copy_from_slice(b"write ");`  
                `cmd[6..].copy_from_slice(&decrypted_body[4..]);`  
                `rpc.rpc_write(&cmd)?;`

                `let mut done = [0u8; FACTOTUM_DONE_LEN];`  
                `let dn = rpc.rpc_read(&mut done)?;`  
                `rpc.rpc_clunk();`  
                `if dn != FACTOTUM_DONE_LEN || !done.starts_with(b"done ") {`  
                    `for b in &mut done { *b = 0; }`  
                    `mux.zeroize_all();`  
                    `return Err(MntAuthError::FactotumRejected);`  
                `}`

                `let mut sec = [0u8; 32];`  
                `sec.copy_from_slice(&done[5..37]);`  
                `let new_secret = ScrubBytes::new(sec);`  
                `for b in &mut sec { *b = 0; }`  
                `for b in &mut done { *b = 0; }`

                `let next_transcript = hasher.finalize();`  
                `if inflight_datagram_rpcs > 0 {`  
                    `*self = Self::DrainDatagramLanes { next_transcript, new_secret };`  
                    `return Ok(0);`  
                `}`

                `self.emit_marker_and_cutover(crypto, mux, next_transcript, &new_secret, now_ns, tx_out)`  
            `}`  
            `_ => {`  
                `mux.zeroize_all();`  
                `Err(MntAuthError::Wire(WireError::UnexpectedRekeyMessage))`  
            `}`  
        `}`  
    `}`

    `pub fn try_flush_drained_cutover<C: AeadPrimitives>(`  
        `&mut self,`  
        `crypto: &C,`  
        `mux: &mut MeshSessionMux,`  
        `inflight_datagram_rpcs: usize,`  
        `now_ns: u64,`  
        `tx_out: &mut [u8],`  
    `) -> Result<usize, MntAuthError> {`  
        `if inflight_datagram_rpcs > 0 {`  
            `return Ok(0);`  
        `}`  
        `let prev = core::mem::replace(self, Self::Idle);`  
        `if let Self::DrainDatagramLanes { next_transcript, new_secret } = prev {`  
            `return self.emit_marker_and_cutover(crypto, mux, next_transcript, &new_secret, now_ns, tx_out);`  
        `}`  
        `*self = prev;`  
        `Ok(0)`  
    `}`

    `fn emit_marker_and_cutover<C: AeadPrimitives>(`  
        `&mut self,`  
        `crypto: &C,`  
        `mux: &mut MeshSessionMux,`  
        `next_transcript: [u8; 32],`  
        `new_secret: &ScrubBytes<32>,`  
        `now_ns: u64,`  
        `tx_out: &mut [u8],`  
    `) -> Result<usize, MntAuthError> {`  
        `let target_gen = mux.tx_gen.wrapping_add(1);`  
        `let n = Self::seal_rekey_control(`  
            `crypto,`  
            `mux,`  
            `Opcode::Trekey,`  
            `REKEY_KIND_MARKER,`  
            `target_gen,`  
            `&[0u8; 32],`  
            `tx_out,`  
        `)?;`  
        `mux.cutover_tx_generation(`  
            `crypto,`  
            `Direction::ClientToServer,`  
            `Direction::ServerToClient,`  
            `next_transcript,`  
            `new_secret.expose(),`  
            `now_ns,`  
        `);`  
        `*self = Self::AwaitRekeyAck;`  
        `Ok(n)`  
    `}`

    `fn seal_rekey_control<C: AeadPrimitives>(`  
        `crypto: &C,`  
        `mux: &mut MeshSessionMux,`  
        `op: Opcode,`  
        `kind: u8,`  
        `generation: u32,`  
        `confirm: &[u8; 32],`  
        `tx_out: &mut [u8],`  
    `) -> Result<usize, MntAuthError> {`  
        `let hdr_off = 28 + 16;`  
        `tx_out[hdr_off] = kind;`  
        `tx_out[hdr_off + 1..hdr_off + 5].copy_from_slice(&generation.to_le_bytes());`  
        `tx_out[hdr_off + 5..hdr_off + 37].copy_from_slice(confirm);`  
        `let n = mux.seal_in_place(`  
            `crypto,`  
            `MeshLane::Control,`  
            `op,`  
            `NOTAG,`  
            `FrameFlags::default(),`  
            `[0u8; 8],`  
            `0,`  
            `&[],`  
            `0,`  
            `TREKEY_BODY_LEN,`  
            `tx_out,`  
        `)?;`  
        `Ok(n)`  
    `}`  
`}`

`fn absorb_standard_rekey_frame<H: TranscriptHasher>(hasher: &mut H, msg_type: u8, unpadded_body: &[u8]) {`  
    `let std_size = (7 + unpadded_body.len()) as u32;`  
    `let mut prefix = [0u8; 7];`  
    `prefix[0..4].copy_from_slice(&std_size.to_le_bytes());`  
    `prefix[4] = msg_type;`  
    `prefix[5..7].copy_from_slice(&NOTAG.to_le_bytes());`  
    `hasher.update(&prefix);`  
    `hasher.update(unpadded_body);`  
`}`

`fn encode_plain_version(op: u8, msize: u32, dialect: &[u8], out: &mut [u8]) -> Result<usize, MntAuthError> {`  
    `let total = 7 + 4 + 2 + dialect.len();`  
    `if out.len() < total {`  
        `return Err(MntAuthError::Wire(WireError::BufferTooSmall));`  
    `}`  
    `out[0..4].copy_from_slice(&(total as u32).to_le_bytes());`  
    `out[4] = op;`  
    `out[5..7].copy_from_slice(&NOTAG.to_le_bytes());`  
    `out[7..11].copy_from_slice(&msize.to_le_bytes());`  
    `out[11..13].copy_from_slice(&(dialect.len() as u16).to_le_bytes());`  
    `out[13..total].copy_from_slice(dialect);`  
    `Ok(total)`  
`}`

`fn encode_tauth_body(afid: u32, uname: &str, aname: &str, out: &mut [u8]) -> Result<usize, MntAuthError> {`  
    `let ub = uname.as_bytes();`  
    `let ab = aname.as_bytes();`  
    `let len = 4 + 2 + ub.len() + 2 + ab.len();`  
    `if out.len() < len {`  
        `return Err(MntAuthError::Wire(WireError::BufferTooSmall));`  
    `}`  
    `out[0..4].copy_from_slice(&afid.to_le_bytes());`  
    `out[4..6].copy_from_slice(&(ub.len() as u16).to_le_bytes());`  
    `out[6..6 + ub.len()].copy_from_slice(ub);`  
    `let a_off = 6 + ub.len();`  
    `out[a_off..a_off + 2].copy_from_slice(&(ab.len() as u16).to_le_bytes());`  
    `out[a_off + 2..len].copy_from_slice(ab);`  
    `Ok(len)`  
`}`

`fn encode_attach_body(fid: u32, afid: u32, uname: &str, aname: &str, out: &mut [u8]) -> Result<usize, MntAuthError> {`  
    `if out.len() < 4 {`  
        `return Err(MntAuthError::Wire(WireError::BufferTooSmall));`  
    `}`  
    `out[0..4].copy_from_slice(&fid.to_le_bytes());`  
    `let rest = encode_tauth_body(afid, uname, aname, &mut out[4..])?;`  
    `Ok(4 + rest)`  
`}`

`fn encode_plain_tauth(tag: u16, afid: u32, uname: &str, aname: &str, out: &mut [u8]) -> Result<usize, MntAuthError> {`  
    `let body_len = encode_tauth_body(afid, uname, aname, &mut out[7..])?;`  
    `let total = 7 + body_len;`  
    `out[0..4].copy_from_slice(&(total as u32).to_le_bytes());`  
    `out[4] = Opcode::Tauth as u8;`  
    `out[5..7].copy_from_slice(&tag.to_le_bytes());`  
    `Ok(total)`  
`}`

`fn encode_plain_twrite(tag: u16, fid: u32, offset: u64, data: &[u8], out: &mut [u8]) -> Result<usize, MntAuthError> {`  
    `let total = 7 + 4 + 8 + 4 + data.len();`  
    `if out.len() < total {`  
        `return Err(MntAuthError::Wire(WireError::BufferTooSmall));`  
    `}`  
    `out[0..4].copy_from_slice(&(total as u32).to_le_bytes());`  
    `out[4] = Opcode::Twrite as u8;`  
    `out[5..7].copy_from_slice(&tag.to_le_bytes());`  
    `out[7..11].copy_from_slice(&fid.to_le_bytes());`  
    `out[11..19].copy_from_slice(&offset.to_le_bytes());`  
    `out[19..23].copy_from_slice(&(data.len() as u32).to_le_bytes());`  
    `out[23..total].copy_from_slice(data);`  
    `Ok(total)`  
`}`

`fn encode_plain_tread(tag: u16, fid: u32, offset: u64, count: u32, out: &mut [u8]) -> Result<usize, MntAuthError> {`  
    `let total = 7 + 4 + 8 + 4;`  
    `if out.len() < total {`  
        `return Err(MntAuthError::Wire(WireError::BufferTooSmall));`  
    `}`  
    `out[0..4].copy_from_slice(&(total as u32).to_le_bytes());`  
    `out[4] = Opcode::Tread as u8;`  
    `out[5..7].copy_from_slice(&tag.to_le_bytes());`  
    `out[7..11].copy_from_slice(&fid.to_le_bytes());`  
    `out[11..19].copy_from_slice(&offset.to_le_bytes());`  
    `out[19..23].copy_from_slice(&count.to_le_bytes());`  
    `Ok(total)`  
`}`

`fn parse_plain_header(buf: &[u8]) -> Result<(u8, u16, &[u8]), MntAuthError> {`  
    `if buf.len() < 7 {`  
        `return Err(MntAuthError::MalformedPlainFrame);`  
    `}`  
    `let sz = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;`  
    `if sz != buf.len() || sz < 7 {`  
        `return Err(MntAuthError::MalformedPlainFrame);`  
    `}`  
    `let op = buf[4];`  
    `let tag = u16::from_le_bytes([buf[5], buf[6]]);`  
    `Ok((op, tag, &buf[7..]))`  
`}`

`fn encode_hex_16(bytes: &[u8; 16]) -> [u8; 32] {`  
    `const HEX: &[u8; 16] = b"0123456789abcdef";`  
    `let mut out = [0u8; 32];`  
    `for (i, &b) in bytes.iter().enumerate() {`  
        `out[2 * i] = HEX[(b >> 4) as usize];`  
        `out[2 * i + 1] = HEX[(b & 0x0f) as usize];`  
    `}`  
    `out`  
`}`

## 11. Server-Side Responder & Namespace Exporter (`port/src/exportfs.rs`)

On the server QEMU node, `exportfs` inspects the opening `Tversion` frame: if the peer requests `"9P2000.aead"`, it drives `/mnt/factotum/rpc` in `role=server` mode (`Direction::ServerToClient` for TX, `Direction::ClientToServer` for RX) and transitions into sealed multi-lane dispatch; if the peer presents `"9P2000"`, `"9P2000.u"`, `"9P2000.e"`, or `"9P2000.L"`, it delegates the channel to `port/src/legacy_9p.rs` unless `RFNOLEGACY` is asserted on the exporting process.

For `Tread` requests, `ExportSession` automatically routes `Volatile` synthetic files (`/proc`, `/net`, console) and sub-page reads unpadded onto `MeshLane::Metadata`, while routing page-sized `Immutable`/`Leased` reads onto `MeshLane::BulkPage` with `FrameFlags::PAGE_ALIGNED` so the client NIC/driver stages 4 KB ciphertext pages directly into `ds/` `UninitializedFrame` slots.

```rust
#![no_std]
#![forbid(unsafe_code)]

use crypto::lane::{AeadPrimitives, Direction, MeshLane, ScrubBytes};
use crypto::noise_ik::{MSG1_LEN, MSG2_LEN};

use crate::devmnt::{FactotumRpcChan, MntAuthError, TranscriptHasher};
use crate::mesh_mux::{MeshSessionMux, VerifiedHeader};
use crate::wire_aead::{
    FrameFlags, Opcode, StatefulHandle, StatelessCap, WireError,
    AFID_REKEY, NOTAG, PAGE_SIZE,
};
use crate::wire_tlv::{QidVolatilityExt, TlvWriter, VolatilityClass};

const DIALECT_AEAD: &[u8] = b"9P2000.aead";
const FACTOTUM_DONE_LEN: usize = 5 + 32 + 32 + 16;
const TREKEY_BODY_LEN: usize = 1 + 4 + 32;

const REKEY_KIND_MARKER: u8 = 1;
const REKEY_KIND_ACK: u8    = 2;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DialectDecision {
    NativeAead { negotiated_msize: u32 },
    DelegateLegacyGateway,
    RejectUnsupported,
}

pub trait ExportVfs {
    fn server_epoch(&self) -> u16;
    fn verify_cap_token(&self, token: &[u8; 32]) -> Option<u32>;
    fn volume_secret(&self, authority_id: u32) -> Option<[u8; 32]>;
    fn attach_root(
        &mut self,
        client_id: u32,
        uname: &str,
        aname: &str,
    ) -> Result<([u8; 13], StatefulHandle), &'static str>;
    fn walk(
        &mut self,
        client_id: u32,
        base: StatefulHandle,
        names: &[&str],
    ) -> Result<WalkOutcome, &'static str>;
    fn open(
        &mut self,
        client_id: u32,
        handle: StatefulHandle,
        mode: u8,
    ) -> Result<([u8; 13], u32, QidVolatilityExt), &'static str>;
    fn read_stateful(
        &mut self,
        client_id: u32,
        handle: StatefulHandle,
        offset: u64,
        out: &mut [u8],
    ) -> Result<(usize, VolatilityClass), &'static str>;
    fn read_stateless(
        &mut self,
        cap: &StatelessCap,
        offset: u64,
        out: &mut [u8],
    ) -> Result<usize, &'static str>;
    fn write_stateful(
        &mut self,
        client_id: u32,
        handle: StatefulHandle,
        offset: u64,
        data: &[u8],
    ) -> Result<usize, &'static str>;
    fn clunk(&mut self, client_id: u32, handle: StatefulHandle) -> Result<(), &'static str>;
}

pub struct WalkOutcome {
    pub qids: [[u8; 13]; 16],
    pub nqids: usize,
    pub minted_handle: Option<StatefulHandle>,
    pub stateless_cap: Option<StatelessCap>,
    pub volatility: Option<QidVolatilityExt>,
}

enum ResponderBootstrapStep<H: TranscriptHasher> {
    ExpectTversion,
    ExpectTauth { hasher: H, negotiated_msize: u32 },
    ExpectMsg1Write { hasher: H, negotiated_msize: u32, afid: u32 },
    ExpectMsg2Read {
        hasher: H,
        negotiated_msize: u32,
        afid: u32,
        msg2: [u8; MSG2_LEN],
    },
    Complete,
}

pub struct ServerBootstrapDriver<H: TranscriptHasher> {
    step: ResponderBootstrapStep<H>,
    max_msize: u32,
    server_epoch: u16,
    forbid_legacy: bool,
    datagram_mesh: bool,
}

impl<H: TranscriptHasher> ServerBootstrapDriver<H> {
    pub const fn new(
        max_msize: u32,
        server_epoch: u16,
        forbid_legacy: bool,
        datagram_mesh: bool,
    ) -> Self {
        Self {
            step: ResponderBootstrapStep::ExpectTversion,
            max_msize,
            server_epoch,
            forbid_legacy,
            datagram_mesh,
        }
    }

    pub fn on_plain_frame<C: AeadPrimitives, F: FactotumRpcChan>(
        &mut self,
        crypto: &C,
        rpc: &mut F,
        rx_frame: &[u8],
        tx_out: &mut [u8],
    ) -> Result<(usize, Option<ExportSession<H>>, Option<DialectDecision>), MntAuthError> {
        let (op, tag, body) = parse_plain_frame(rx_frame)?;
        let prev = core::mem::replace(&mut self.step, ResponderBootstrapStep::Complete);

        match prev {
            ResponderBootstrapStep::ExpectTversion => {
                if op != Opcode::Tversion as u8 || tag != NOTAG || body.len() < 6 {
                    return Err(MntAuthError::MalformedPlainFrame);
                }
                let cli_msize = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
                let vlen = u16::from_le_bytes([body[4], body[5]]) as usize;
                if body.len() < 6 + vlen {
                    return Err(MntAuthError::MalformedPlainFrame);
                }
                let dialect = &body[6..6 + vlen];

                if dialect != DIALECT_AEAD {
                    let is_legacy = matches!(
                        dialect,
                        b"9P2000" | b"9P2000.u" | b"9P2000.e" | b"9P2000.L"
                    );
                    if is_legacy && !self.forbid_legacy {
                        return Ok((0, None, Some(DialectDecision::DelegateLegacyGateway)));
                    }
                    return Err(MntAuthError::VersionDowngradeRejected);
                }

                let negotiated_msize = cli_msize.clamp(4096 + 128, self.max_msize);
                let mut hasher = H::new();
                hasher.update(rx_frame);

                // Emit Rversion with trailing server_epoch[2] (Phase 6 D-05 / DIST-05); H_0 absorbs the full frame.
                let n = encode_plain_rversion(
                    negotiated_msize,
                    DIALECT_AEAD,
                    self.server_epoch,
                    tx_out,
                )?;
                hasher.update(&tx_out[..n]);

                self.step = ResponderBootstrapStep::ExpectTauth { hasher, negotiated_msize };
                Ok((n, None, Some(DialectDecision::NativeAead { negotiated_msize })))
            }

            ResponderBootstrapStep::ExpectTauth { mut hasher, negotiated_msize } => {
                if op != Opcode::Tauth as u8 || body.len() < 8 {
                    return Err(MntAuthError::UnexpectedReplyOpcode(op));
                }
                let afid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
                hasher.update(rx_frame);

                rpc.rpc_write(b"start proto=noise_ik role=server dom=mesh")?;
                let mut status = [0u8; 16];
                let sn = rpc.rpc_read(&mut status)?;
                if &status[..sn] != b"ok" {
                    return Err(MntAuthError::FactotumRejected);
                }

                let aqid = make_auth_qid(afid as u64);
                let n = encode_plain_rauth(tag, &aqid, tx_out)?;
                hasher.update(&tx_out[..n]);

                self.step = ResponderBootstrapStep::ExpectMsg1Write {
                    hasher,
                    negotiated_msize,
                    afid,
                };
                Ok((n, None, None))
            }

            ResponderBootstrapStep::ExpectMsg1Write { mut hasher, negotiated_msize, afid } => {
                if op != Opcode::Twrite as u8 || body.len() < 16 + MSG1_LEN {
                    return Err(MntAuthError::UnexpectedReplyOpcode(op));
                }
                let req_fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
                let count = u32::from_le_bytes([body[12], body[13], body[14], body[15]]) as usize;
                if req_fid != afid || count != MSG1_LEN {
                    return Err(MntAuthError::MalformedPlainFrame);
                }
                hasher.update(rx_frame);

                let mut cmd = [0u8; 6 + MSG1_LEN];
                cmd[..6].copy_from_slice(b"write ");
                cmd[6..].copy_from_slice(&body[16..16 + MSG1_LEN]);
                rpc.rpc_write(&cmd)?;

                let mut msg2_rpc = [0u8; 6 + MSG2_LEN];
                let rn = rpc.rpc_read(&mut msg2_rpc)?;
                if rn != 6 + MSG2_LEN || !msg2_rpc.starts_with(b"write ") {
                    return Err(MntAuthError::FactotumRejected);
                }
                let mut msg2 = [0u8; MSG2_LEN];
                msg2.copy_from_slice(&msg2_rpc[6..]);

                let n = encode_plain_rwrite(tag, MSG1_LEN as u32, tx_out)?;
                hasher.update(&tx_out[..n]);

                self.step = ResponderBootstrapStep::ExpectMsg2Read {
                    hasher,
                    negotiated_msize,
                    afid,
                    msg2,
                };
                Ok((n, None, None))
            }

            ResponderBootstrapStep::ExpectMsg2Read { mut hasher, negotiated_msize, afid, msg2 } => {
                if op != Opcode::Tread as u8 || body.len() < 16 {
                    return Err(MntAuthError::UnexpectedReplyOpcode(op));
                }
                let req_fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
                let want = u32::from_le_bytes([body[12], body[13], body[14], body[15]]) as usize;
                if req_fid != afid || want < MSG2_LEN {
                    return Err(MntAuthError::MalformedPlainFrame);
                }
                hasher.update(rx_frame);

                let n = encode_plain_rread(tag, &msg2, tx_out)?;
                hasher.update(&tx_out[..n]);

                let mut done = [0u8; FACTOTUM_DONE_LEN];
                let dn = rpc.rpc_read(&mut done)?;
                rpc.rpc_clunk();
                if dn != FACTOTUM_DONE_LEN || !done.starts_with(b"done ") {
                    for b in &mut done { *b = 0; }
                    return Err(MntAuthError::FactotumRejected);
                }

                let mut sec_raw = [0u8; 32];
                sec_raw.copy_from_slice(&done[5..37]);
                let s_session = ScrubBytes::new(sec_raw);
                for b in &mut sec_raw { *b = 0; }

                let mut peer_node_id = [0u8; 16];
                peer_node_id.copy_from_slice(&done[69..85]);
                for b in &mut done { *b = 0; }
                core::hint::black_box(&done);

                // Responder directions: TX = ServerToClient, RX = ClientToServer
                let h0 = hasher.finalize();
                let mux = MeshSessionMux::bootstrap(
                    crypto,
                    Direction::ServerToClient,
                    Direction::ClientToServer,
                    h0,
                    s_session.expose(),
                    negotiated_msize,
                    self.datagram_mesh,
                );

                let session = ExportSession {
                    mux,
                    peer_node_id,
                    default_client_id: None,
                    rekey: ServerRekeyResponder::Idle,
                };
                self.step = ResponderBootstrapStep::Complete;
                Ok((n, Some(session), None))
            }

            ResponderBootstrapStep::Complete => Err(MntAuthError::MalformedPlainFrame),
        }
    }
}

enum ServerRekeyResponder<H: TranscriptHasher> {
    Idle,
    ExpectMsg1Write { hasher: H },
    ExpectMsg2Read { hasher: H, msg2: [u8; MSG2_LEN] },
    ReadyForClientMarker,
}

pub struct ExportSession<H: TranscriptHasher> {
    pub mux: MeshSessionMux,
    pub peer_node_id: [u8; 16],
    pub default_client_id: Option<u32>,
    rekey: ServerRekeyResponder<H>,
}

impl<H: TranscriptHasher> ExportSession<H> {
    #[allow(clippy::too_many_arguments)]
    pub fn handle_packet<C: AeadPrimitives, V: ExportVfs, F: FactotumRpcChan>(
        &mut self,
        crypto: &C,
        vfs: &mut V,
        rpc: &mut F,
        rx_lane: MeshLane,
        queue_residence_ns: u64,
        now_ns: u64,
        rx_pkt: &mut [u8],
        tx_pkt: &mut [u8],
    ) -> Result<Option<(MeshLane, usize)>, MntAuthError> {
        let verified = self.mux.verify_header_stage(crypto, rx_lane, rx_pkt)?;
        let op = Opcode::from_u8(verified.header.msg_type)?;
        let param_len = if op == Opcode::Twrite { 12 } else if op == Opcode::Tstream { 20 } else { 0 };

        self.mux.finalize_ingress_packet(crypto, rx_lane, &verified, rx_pkt, true, param_len)?;

        if let Some(budget) = verified.extensions.remaining_budget_ns {
            if budget <= queue_residence_ns {
                return Ok(None);
            }
        }

        let pt = &rx_pkt[verified.ciphertext_offset..verified.ciphertext_offset + verified.ciphertext_len];

        if verified.header.tag() == NOTAG {
            let n = self.handle_notag_rekey(crypto, rpc, &verified, pt, now_ns, tx_pkt)?;
            return Ok(if n > 0 { Some((MeshLane::Control, n)) } else { None });
        }

        let client_id = if let Some(ref tok) = verified.extensions.cap_token {
            let cid = vfs.verify_cap_token(tok).ok_or(MntAuthError::FactotumRejected)?;
            if self.default_client_id.is_none() {
                self.default_client_id = Some(cid);
            }
            cid
        } else {
            self.default_client_id.ok_or(MntAuthError::FactotumRejected)?
        };

        let tag = verified.header.tag();
        match self.dispatch_vfs_op(crypto, vfs, client_id, op, tag, &verified, pt, tx_pkt) {
            Ok((out_lane, n)) => Ok(Some((out_lane, n))),
            Err(emsg) => {
                let n = self.seal_rerror(crypto, rx_lane, tag, emsg, tx_pkt)?;
                Ok(Some((rx_lane, n)))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_vfs_op<C: AeadPrimitives, V: ExportVfs>(
        &mut self,
        crypto: &C,
        vfs: &mut V,
        client_id: u32,
        op: Opcode,
        tag: u16,
        verified: &VerifiedHeader,
        pt: &[u8],
        tx_pkt: &mut [u8],
    ) -> Result<(MeshLane, usize), &'static str> {
        match op {
            Opcode::Tattach => {
                if pt.len() < 12 { return Err("malformed Tattach"); }
                let (uname, rest) = decode_str(&pt[8..])?;
                let (aname, _) = decode_str(rest)?;
                let (qid, root_h) = vfs.attach_root(client_id, uname, aname)?;

                let hdr_off = 28 + 16;
                tx_pkt[hdr_off..hdr_off + 13].copy_from_slice(&qid);
                tx_pkt[hdr_off + 13..hdr_off + 21].copy_from_slice(&root_h.to_wire());

                let n = self.mux.seal_in_place(
                    crypto, MeshLane::Metadata, Opcode::Rattach, tag,
                    FrameFlags::default(), root_h.to_wire(), 0, &[], 0, 21, tx_pkt,
                ).map_err(|_| "seal Rattach failed")?;
                Ok((MeshLane::Metadata, n))
            }

            Opcode::Twalk => {
                if pt.len() < 10 { return Err("malformed Twalk"); }
                let base_h = StatefulHandle::from_wire(verified.header.fid_handle)
                    .map_err(|_| "invalid FidHandle")?;
                let nwname = u16::from_le_bytes([pt[8], pt[9]]) as usize;
                if nwname > 16 { return Err("MAXWELEM exceeded"); }
                let mut names = [""; 16];
                let mut cursor = &pt[10..];
                for slot in names.iter_mut().take(nwname) {
                    let (seg, tail) = decode_str(cursor)?;
                    *slot = seg;
                    cursor = tail;
                }

                let outcome = vfs.walk(client_id, base_h, &names[..nwname])?;
                let mut tlv_buf = [0u8; 64];
                let mut tw = TlvWriter::new(&mut tlv_buf);
                if let Some(vol) = outcome.volatility {
                    tw.push_qid_volatility(vol).map_err(|_| "tlv encode")?;
                }
                if let Some(ref scap) = outcome.stateless_cap {
                    tw.push_stateless_cap(scap).map_err(|_| "tlv encode")?;
                }
                let (ext_mask, ext_len) = tw.finish();

                let hdr_off = 28 + (ext_len as usize) + 16;
                tx_pkt[hdr_off..hdr_off + 2].copy_from_slice(&(outcome.nqids as u16).to_le_bytes());
                let mut bpos = hdr_off + 2;
                for q in outcome.qids.iter().take(outcome.nqids) {
                    tx_pkt[bpos..bpos + 13].copy_from_slice(q);
                    bpos += 13;
                }
                let out_fid = if let Some(mh) = outcome.minted_handle {
                    let w = mh.to_wire();
                    tx_pkt[bpos..bpos + 8].copy_from_slice(&w);
                    bpos += 8;
                    w
                } else {
                    [0u8; 8]
                };

                let n = self.mux.seal_in_place(
                    crypto, MeshLane::Metadata, Opcode::Rwalk, tag,
                    FrameFlags::default(), out_fid, ext_mask,
                    &tlv_buf[..ext_len as usize], 0, bpos - hdr_off, tx_pkt,
                ).map_err(|_| "seal Rwalk failed")?;
                Ok((MeshLane::Metadata, n))
            }

            Opcode::Topen => {
                if pt.len() < 5 { return Err("malformed Topen"); }
                let h = StatefulHandle::from_wire(verified.header.fid_handle)
                    .map_err(|_| "invalid FidHandle")?;
                let (qid, iounit, vol) = vfs.open(client_id, h, pt[4])?;

                let mut tlv_buf = [0u8; 16];
                let mut tw = TlvWriter::new(&mut tlv_buf);
                tw.push_qid_volatility(vol).map_err(|_| "tlv encode")?;
                let (ext_mask, ext_len) = tw.finish();

                let hdr_off = 28 + (ext_len as usize) + 16;
                tx_pkt[hdr_off..hdr_off + 13].copy_from_slice(&qid);
                tx_pkt[hdr_off + 13..hdr_off + 17].copy_from_slice(&iounit.to_le_bytes());

                let n = self.mux.seal_in_place(
                    crypto, MeshLane::Metadata, Opcode::Ropen, tag,
                    FrameFlags::default(), h.to_wire(), ext_mask,
                    &tlv_buf[..ext_len as usize], 0, 17, tx_pkt,
                ).map_err(|_| "seal Ropen failed")?;
                Ok((MeshLane::Metadata, n))
            }

            Opcode::Tread => {
                if pt.len() < 16 { return Err("malformed Tread"); }
                let offset = u64::from_le_bytes([
                    pt[4], pt[5], pt[6], pt[7], pt[8], pt[9], pt[10], pt[11],
                ]);
                let req_count = u32::from_le_bytes([pt[12], pt[13], pt[14], pt[15]]) as usize;
                let hdr_off = 28 + 16;
                let max_data = (self.mux.negotiated_msize as usize)
                    .saturating_sub(hdr_off + 4 + PAGE_SIZE + 32)
                    .min(req_count);

                let (nread, vol_class) = if let Some(ref scap) = verified.extensions.stateless_cap {
                    let auth_id = u32::from_le_bytes(scap.authority_id_le);
                    let secret = vfs.volume_secret(auth_id).ok_or("unknown volume authority")?;
                    if !scap.verify(crypto, &secret, vfs.server_epoch()) {
                        return Err("invalid StatelessCap");
                    }
                    let n = vfs.read_stateless(scap, offset, &mut tx_pkt[hdr_off + 4..hdr_off + 4 + max_data])?;
                    (n, VolatilityClass::Immutable)
                } else {
                    let h = StatefulHandle::from_wire(verified.header.fid_handle)
                        .map_err(|_| "invalid FidHandle")?;
                    vfs.read_stateful(client_id, h, offset, &mut tx_pkt[hdr_off + 4..hdr_off + 4 + max_data])?
                };

                tx_pkt[hdr_off..hdr_off + 4].copy_from_slice(&(nread as u32).to_le_bytes());

                let use_bulk_page = vol_class != VolatilityClass::Volatile
                    && (nread >= PAGE_SIZE || ((offset as usize) % PAGE_SIZE == 0 && req_count >= PAGE_SIZE))
                    && nread > 0;

                if use_bulk_page {
                    let padded_pages = (nread + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
                    for z in &mut tx_pkt[hdr_off + 4 + nread..hdr_off + 4 + padded_pages] {
                        *z = 0;
                    }
                    let total = self.mux.seal_in_place(
                        crypto, MeshLane::BulkPage, Opcode::Rread, tag,
                        FrameFlags(FrameFlags::PAGE_ALIGNED), verified.header.fid_handle,
                        0, &[], 4, 4 + padded_pages, tx_pkt,
                    ).map_err(|_| "seal BulkPage Rread failed")?;
                    Ok((MeshLane::BulkPage, total))
                } else {
                    let total = self.mux.seal_in_place(
                        crypto, MeshLane::Metadata, Opcode::Rread, tag,
                        FrameFlags::default(), verified.header.fid_handle,
                        0, &[], 0, 4 + nread, tx_pkt,
                    ).map_err(|_| "seal Metadata Rread failed")?;
                    Ok((MeshLane::Metadata, total))
                }
            }

            Opcode::Twrite => {
                if pt.len() < 12 { return Err("malformed Twrite"); }
                let h = StatefulHandle::from_wire(verified.header.fid_handle)
                    .map_err(|_| "invalid FidHandle")?;
                let offset = u64::from_le_bytes([
                    pt[0], pt[1], pt[2], pt[3], pt[4], pt[5], pt[6], pt[7],
                ]);
                let count = u32::from_le_bytes([pt[8], pt[9], pt[10], pt[11]]) as usize;
                if pt.len() < 12 + count { return Err("truncated Twrite payload"); }
                let written = vfs.write_stateful(client_id, h, offset, &pt[12..12 + count])?;

                let hdr_off = 28 + 16;
                tx_pkt[hdr_off..hdr_off + 4].copy_from_slice(&(written as u32).to_le_bytes());
                let n = self.mux.seal_in_place(
                    crypto, MeshLane::Metadata, Opcode::Rwrite, tag,
                    FrameFlags::default(), h.to_wire(), 0, &[], 0, 4, tx_pkt,
                ).map_err(|_| "seal Rwrite failed")?;
                Ok((MeshLane::Metadata, n))
            }

            Opcode::Tclunk => {
                let h = StatefulHandle::from_wire(verified.header.fid_handle)
                    .map_err(|_| "invalid FidHandle")?;
                vfs.clunk(client_id, h)?;
                let n = self.mux.seal_in_place(
                    crypto, MeshLane::Metadata, Opcode::Rclunk, tag,
                    FrameFlags::default(), [0u8; 8], 0, &[], 0, 0, tx_pkt,
                ).map_err(|_| "seal Rclunk failed")?;
                Ok((MeshLane::Metadata, n))
            }

            _ => Err("opcode not yet wired in exportfs"),
        }
    }

    fn handle_notag_rekey<C: AeadPrimitives, F: FactotumRpcChan>(
        &mut self,
        crypto: &C,
        rpc: &mut F,
        verified: &VerifiedHeader,
        pt: &[u8],
        _now_ns: u64,
        tx_pkt: &mut [u8],
    ) -> Result<usize, MntAuthError> {
        let op = Opcode::from_u8(verified.header.msg_type)?;

        if op == Opcode::Trekey {
            if pt.len() != TREKEY_BODY_LEN || pt[0] != REKEY_KIND_MARKER {
                self.mux.zeroize_all();
                return Err(MntAuthError::Wire(WireError::UnexpectedRekeyMessage));
            }
            let confirm = self.mux.on_peer_rekey_marker(crypto)?;
            let hdr_off = 28 + 16;
            tx_pkt[hdr_off] = REKEY_KIND_ACK;
            tx_pkt[hdr_off + 1..hdr_off + 5].copy_from_slice(&self.mux.rx_gen.to_le_bytes());
            tx_pkt[hdr_off + 5..hdr_off + 37].copy_from_slice(&confirm);

            let n = self.mux.seal_in_place(
                crypto, MeshLane::Control, Opcode::Rrekey, NOTAG,
                FrameFlags::default(), [0u8; 8], 0, &[], 0, TREKEY_BODY_LEN, tx_pkt,
            )?;
            self.rekey = ServerRekeyResponder::Idle;
            return Ok(n);
        }

        if op == Opcode::Rrekey {
            if pt.len() != TREKEY_BODY_LEN || pt[0] != REKEY_KIND_ACK {
                self.mux.zeroize_all();
                return Err(MntAuthError::Wire(WireError::UnexpectedRekeyMessage));
            }
            let ack_gen = u32::from_le_bytes([pt[1], pt[2], pt[3], pt[4]]);
            let mut confirm = [0u8; 32];
            confirm.copy_from_slice(&pt[5..37]);
            self.mux.on_peer_rekey_ack(crypto, ack_gen, &confirm)?;
            return Ok(0);
        }

        let prev = core::mem::replace(&mut self.rekey, ServerRekeyResponder::Idle);
        match (prev, op) {
            (ServerRekeyResponder::Idle, Opcode::Tauth) => {
                if pt.len() < 4 || u32::from_le_bytes([pt[0], pt[1], pt[2], pt[3]]) != AFID_REKEY {
                    self.mux.zeroize_all();
                    return Err(MntAuthError::Wire(WireError::UnexpectedRekeyMessage));
                }
                rpc.rpc_write(b"start proto=noise_ik role=server dom=mesh")?;
                let mut st = [0u8; 16];
                let sn = rpc.rpc_read(&mut st)?;
                if &st[..sn] != b"ok" {
                    return Err(MntAuthError::FactotumRejected);
                }

                let mut hasher = H::new();
                hasher.update(&self.mux.transcript_hash);
                absorb_std_frame(&mut hasher, Opcode::Tauth as u8, pt);

                let aqid = make_auth_qid(AFID_REKEY as u64);
                absorb_std_frame(&mut hasher, Opcode::Rauth as u8, &aqid);

                let hdr_off = 28 + 16;
                tx_pkt[hdr_off..hdr_off + 13].copy_from_slice(&aqid);
                let n = self.mux.seal_in_place(
                    crypto, MeshLane::Control, Opcode::Rauth, NOTAG,
                    FrameFlags(FrameFlags::REKEY_EXCHANGE), [0u8; 8], 0, &[], 0, 13, tx_pkt,
                )?;
                self.rekey = ServerRekeyResponder::ExpectMsg1Write { hasher };
                Ok(n)
            }

            (ServerRekeyResponder::ExpectMsg1Write { mut hasher }, Opcode::Twrite) => {
                if pt.len() != 12 + MSG1_LEN {
                    self.mux.zeroize_all();
                    return Err(MntAuthError::MalformedPlainFrame);
                }
                let mut std_tw = [0u8; 16 + MSG1_LEN];
                std_tw[0..4].copy_from_slice(&AFID_REKEY.to_le_bytes());
                std_tw[4..16].copy_from_slice(&pt[0..12]);
                std_tw[16..].copy_from_slice(&pt[12..]);
                absorb_std_frame(&mut hasher, Opcode::Twrite as u8, &std_tw);

                let mut cmd = [0u8; 6 + MSG1_LEN];
                cmd[..6].copy_from_slice(b"write ");
                cmd[6..].copy_from_slice(&pt[12..]);
                rpc.rpc_write(&cmd)?;

                let mut msg2_rpc = [0u8; 6 + MSG2_LEN];
                let rn = rpc.rpc_read(&mut msg2_rpc)?;
                if rn != 6 + MSG2_LEN || !msg2_rpc.starts_with(b"write ") {
                    return Err(MntAuthError::FactotumRejected);
                }
                let mut msg2 = [0u8; MSG2_LEN];
                msg2.copy_from_slice(&msg2_rpc[6..]);

                let cnt = (MSG1_LEN as u32).to_le_bytes();
                absorb_std_frame(&mut hasher, Opcode::Rwrite as u8, &cnt);

                let hdr_off = 28 + 16;
                tx_pkt[hdr_off..hdr_off + 4].copy_from_slice(&cnt);
                let n = self.mux.seal_in_place(
                    crypto, MeshLane::Control, Opcode::Rwrite, NOTAG,
                    FrameFlags(FrameFlags::REKEY_EXCHANGE), [0u8; 8], 0, &[], 0, 4, tx_pkt,
                )?;
                self.rekey = ServerRekeyResponder::ExpectMsg2Read { hasher, msg2 };
                Ok(n)
            }

            (ServerRekeyResponder::ExpectMsg2Read { mut hasher, msg2 }, Opcode::Tread) => {
                if pt.len() < 16 || u32::from_le_bytes([pt[0], pt[1], pt[2], pt[3]]) != AFID_REKEY {
                    self.mux.zeroize_all();
                    return Err(MntAuthError::MalformedPlainFrame);
                }
                absorb_std_frame(&mut hasher, Opcode::Tread as u8, &pt[..16]);

                let hdr_off = 28 + 16;
                tx_pkt[hdr_off..hdr_off + 4].copy_from_slice(&(MSG2_LEN as u32).to_le_bytes());
                tx_pkt[hdr_off + 4..hdr_off + 4 + MSG2_LEN].copy_from_slice(&msg2);
                absorb_std_frame(&mut hasher, Opcode::Rread as u8, &tx_pkt[hdr_off..hdr_off + 4 + MSG2_LEN]);

                let n = self.mux.seal_in_place(
                    crypto, MeshLane::Control, Opcode::Rread, NOTAG,
                    FrameFlags(FrameFlags::REKEY_EXCHANGE), [0u8; 8], 0, &[], 0, 4 + MSG2_LEN, tx_pkt,
                )?;

                let mut done = [0u8; FACTOTUM_DONE_LEN];
                let dn = rpc.rpc_read(&mut done)?;
                rpc.rpc_clunk();
                if dn != FACTOTUM_DONE_LEN || !done.starts_with(b"done ") {
                    for b in &mut done { *b = 0; }
                    self.mux.zeroize_all();
                    return Err(MntAuthError::FactotumRejected);
                }
                let mut sec = [0u8; 32];
                sec.copy_from_slice(&done[5..37]);
                let new_secret = ScrubBytes::new(sec);
                for b in &mut sec { *b = 0; }
                for b in &mut done { *b = 0; }

                let next_h = hasher.finalize();
                self.stage_client_rx_only(crypto, next_h, new_secret.expose());
                self.rekey = ServerRekeyResponder::ReadyForClientMarker;
                Ok(n)
            }

            _ => {
                self.mux.zeroize_all();
                Err(MntAuthError::Wire(WireError::UnexpectedRekeyMessage))
            }
        }
    }

    fn stage_client_rx_only<C: AeadPrimitives>(
        &mut self,
        crypto: &C,
        next_transcript: [u8; 32],
        new_session_secret: &[u8; 32],
    ) {
        let target_rx_gen = self.mux.rx_gen.wrapping_add(1);
        let prk = crypto.hkdf_extract(&next_transcript, new_session_secret);
        let staged = MeshLane::ALL.map(|lane| crate::mesh_mux::RxLaneState {
            keys: crypto::lane::LaneKeys::derive(
                crypto, prk.expose(), Direction::ClientToServer, lane, target_rx_gen,
            ),
            window: crypto::lane::ReplayWindow::new(),
        });
        self.mux.install_staged_rx(next_transcript, staged);
    }

    fn seal_rerror<C: AeadPrimitives>(
        &mut self,
        crypto: &C,
        lane: MeshLane,
        tag: u16,
        msg: &str,
        tx_pkt: &mut [u8],
    ) -> Result<usize, MntAuthError> {
        let b = msg.as_bytes();
        let hdr_off = 28 + 16;
        tx_pkt[hdr_off..hdr_off + 2].copy_from_slice(&(b.len() as u16).to_le_bytes());
        tx_pkt[hdr_off + 2..hdr_off + 2 + b.len()].copy_from_slice(b);
        let n = self.mux.seal_in_place(
            crypto, lane, Opcode::Rerror, tag,
            FrameFlags::default(), [0u8; 8], 0, &[], 0, 2 + b.len(), tx_pkt,
        )?;
        Ok(n)
    }
}

fn absorb_std_frame<H: TranscriptHasher>(hasher: &mut H, op: u8, body: &[u8]) {
    let sz = (7 + body.len()) as u32;
    let mut hdr = [0u8; 7];
    hdr[0..4].copy_from_slice(&sz.to_le_bytes());
    hdr[4] = op;
    hdr[5..7].copy_from_slice(&NOTAG.to_le_bytes());
    hasher.update(&hdr);
    hasher.update(body);
}

fn make_auth_qid(path: u64) -> [u8; 13] {
    let mut q = [0u8; 13];
    q[0] = 0x08; // QTAUTH
    q[5..13].copy_from_slice(&path.to_le_bytes());
    q
}

fn decode_str(buf: &[u8]) -> Result<(&str, &[u8]), &'static str> {
    if buf.len() < 2 { return Err("short string"); }
    let len = u16::from_le_bytes([buf[0], buf[1]]) as usize;
    if buf.len() < 2 + len { return Err("truncated string"); }
    let s = core::str::from_utf8(&buf[2..2 + len]).map_err(|_| "bad utf-8")?;
    Ok((s, &buf[2 + len..]))
}

fn parse_plain_frame(buf: &[u8]) -> Result<(u8, u16, &[u8]), MntAuthError> {
    if buf.len() < 7 { return Err(MntAuthError::MalformedPlainFrame); }
    let sz = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if sz != buf.len() || sz < 7 { return Err(MntAuthError::MalformedPlainFrame); }
    Ok((buf[4], u16::from_le_bytes([buf[5], buf[6]]), &buf[7..]))
}

fn encode_plain_rversion(
    msize: u32,
    dialect: &[u8],
    server_epoch: u16,
    out: &mut [u8],
) -> Result<usize, MntAuthError> {
    let total = 7 + 4 + 2 + dialect.len() + 2;
    if out.len() < total { return Err(MntAuthError::Wire(WireError::BufferTooSmall)); }
    out[0..4].copy_from_slice(&(total as u32).to_le_bytes());
    out[4] = Opcode::Rversion as u8;
    out[5..7].copy_from_slice(&NOTAG.to_le_bytes());
    out[7..11].copy_from_slice(&msize.to_le_bytes());
    out[11..13].copy_from_slice(&(dialect.len() as u16).to_le_bytes());
    let ver_end = 13 + dialect.len();
    out[13..ver_end].copy_from_slice(dialect);
    out[ver_end..total].copy_from_slice(&server_epoch.to_le_bytes());
    Ok(total)
}

fn encode_plain_rauth(tag: u16, aqid: &[u8; 13], out: &mut [u8]) -> Result<usize, MntAuthError> {
    if out.len() < 20 { return Err(MntAuthError::Wire(WireError::BufferTooSmall)); }
    out[0..4].copy_from_slice(&20u32.to_le_bytes());
    out[4] = Opcode::Rauth as u8;
    out[5..7].copy_from_slice(&tag.to_le_bytes());
    out[7..20].copy_from_slice(aqid);
    Ok(20)
}

fn encode_plain_rwrite(tag: u16, count: u32, out: &mut [u8]) -> Result<usize, MntAuthError> {
    if out.len() < 11 { return Err(MntAuthError::Wire(WireError::BufferTooSmall)); }
    out[0..4].copy_from_slice(&11u32.to_le_bytes());
    out[4] = Opcode::Rwrite as u8;
    out[5..7].copy_from_slice(&tag.to_le_bytes());
    out[7..11].copy_from_slice(&count.to_le_bytes());
    Ok(11)
}

fn encode_plain_rread(tag: u16, data: &[u8], out: &mut [u8]) -> Result<usize, MntAuthError> {
    let total = 11 + data.len();
    if out.len() < total { return Err(MntAuthError::Wire(WireError::BufferTooSmall)); }
    out[0..4].copy_from_slice(&(total as u32).to_le_bytes());
    out[4] = Opcode::Rread as u8;
    out[5..7].copy_from_slice(&tag.to_le_bytes());
    out[7..11].copy_from_slice(&(data.len() as u32).to_le_bytes());
    out[11..total].copy_from_slice(data);
    Ok(total)
}
```

---

## 12. Demand-Paged Sealed Frame Tracker (`ds/src/aead_pager.rs`)

`AeadBackingTable` handles two critical SMP and cryptographic lifecycle invariants while maintaining `#![forbid(unsafe_code)]` inside `ds/`:

1. **SMP Shared-Address-Space Fault Contention (`RFMEM` / `RFSTACK`):** Two CPUs faulting simultaneously on the same unmapped virtual page coordinate through an atomic CAS state machine (`EMPTY -> SEALED -> DECRYPTING -> RESIDENT`) so ChaCha20 XOR runs strictly once.
2. **Retiring-Generation Drain Prior to `Trekey(MARKER)` Scrubbing:** Because `on_peer_rekey_marker` immediately scrubs generation $g$ RX keys to preserve strict forward secrecy, `materialize_retiring_generation` walks any still-sealed slots matching `(mount_id, g)` and materializes them in-place right before generation $g$'s keys are wiped.

```rust
#![no_std]
#![forbid(unsafe_code)]

use core::sync::atomic::{AtomicU8, Ordering};

pub const PAGE_SIZE: usize = 4096;

const STATE_EMPTY: u8      = 0;
const STATE_SEALED: u8     = 1;
const STATE_DECRYPTING: u8 = 2;
const STATE_RESIDENT: u8   = 3;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SealedPageTicket {
    pub mount_id: u16,
    pub lane_id: u8,
    pub flags: u8,
    pub key_gen: u32,
    pub packet_seq: u64,
    pub pkt_page_idx: u32,
    pub cipher_pfn: u32,
}

pub trait SealedFrameMaterializer {
    fn materialize_page(
        &self,
        ticket: &SealedPageTicket,
        dst_pfn: u32,
        hot_cache_line: usize,
    ) -> Result<(), PagerFaultError>;
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PagerFaultError {
    UnmappedSlot,
    ContendedRetry,
    SessionClosedOrGenerationScrubbed,
    FrameAllocFailed,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FaultResolution {
    Materialized { plain_pfn: u32 },
    AlreadyResident { plain_pfn: u32 },
}

struct AtomicPageSlot {
    state: AtomicU8,
    ticket: spin_cell::TicketCell,
}

mod spin_cell {
    #![forbid(unsafe_code)]
    use super::SealedPageTicket;
    use core::sync::atomic::{AtomicU64, Ordering};

    pub struct TicketCell {
        word0: AtomicU64, // mount_id(16) | lane_id(8) | flags(8) | key_gen(32)
        word1: AtomicU64, // packet_seq(64)
        word2: AtomicU64, // pkt_page_idx(32) | pfn(32)
    }

    impl TicketCell {
        pub const fn new() -> Self {
            Self {
                word0: AtomicU64::new(0),
                word1: AtomicU64::new(0),
                word2: AtomicU64::new(0),
            }
        }

        pub fn store_ticket(&self, t: &SealedPageTicket) {
            let w0 = (t.mount_id as u64)
                | ((t.lane_id as u64) << 16)
                | ((t.flags as u64) << 24)
                | ((t.key_gen as u64) << 32);
            let w2 = (t.pkt_page_idx as u64) | ((t.cipher_pfn as u64) << 32);
            self.word0.store(w0, Ordering::Relaxed);
            self.word1.store(t.packet_seq, Ordering::Relaxed);
            self.word2.store(w2, Ordering::Relaxed);
        }

        pub fn load_ticket(&self) -> SealedPageTicket {
            let w0 = self.word0.load(Ordering::Relaxed);
            let w1 = self.word1.load(Ordering::Relaxed);
            let w2 = self.word2.load(Ordering::Relaxed);
            SealedPageTicket {
                mount_id: (w0 & 0xFFFF) as u16,
                lane_id: ((w0 >> 16) & 0xFF) as u8,
                flags: ((w0 >> 24) & 0xFF) as u8,
                key_gen: (w0 >> 32) as u32,
                packet_seq: w1,
                pkt_page_idx: (w2 & 0xFFFF_FFFF) as u32,
                cipher_pfn: (w2 >> 32) as u32,
            }
        }

        pub fn store_resident_pfn(&self, pfn: u32) {
            self.word2.store((pfn as u64) << 32, Ordering::Relaxed);
        }

        pub fn load_resident_pfn(&self) -> u32 {
            (self.word2.load(Ordering::Relaxed) >> 32) as u32
        }
    }
}

pub struct AeadBackingTable<const PAGES: usize> {
    slots: [AtomicPageSlot; PAGES],
}

impl<const PAGES: usize> AeadBackingTable<PAGES> {
    pub const fn new() -> Self {
        const INIT: AtomicPageSlot = AtomicPageSlot {
            state: AtomicU8::new(STATE_EMPTY),
            ticket: spin_cell::TicketCell::new(),
        };
        Self { slots: [INIT; PAGES] }
    }

    pub fn stage_verified_ciphertext(&self, vpage_idx: usize, ticket: SealedPageTicket) -> bool {
        let Some(slot) = self.slots.get(vpage_idx) else {
            return false;
        };
        if slot
            .state
            .compare_exchange(STATE_EMPTY, STATE_DECRYPTING, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return false;
        }
        slot.ticket.store_ticket(&ticket);
        slot.state.store(STATE_SEALED, Ordering::Release);
        true
    }

    pub fn resolve_page_fault<M: SealedFrameMaterializer>(
        &self,
        vpage_idx: usize,
        fault_va: usize,
        dst_pfn: u32,
        materializer: &M,
    ) -> Result<FaultResolution, PagerFaultError> {
        let slot = self.slots.get(vpage_idx).ok_or(PagerFaultError::UnmappedSlot)?;
        let hot_line = (fault_va & (PAGE_SIZE - 1)) >> 6;

        match slot.state.load(Ordering::Acquire) {
            STATE_EMPTY => Err(PagerFaultError::UnmappedSlot),
            STATE_RESIDENT => Ok(FaultResolution::AlreadyResident {
                plain_pfn: slot.ticket.load_resident_pfn(),
            }),
            STATE_DECRYPTING => Err(PagerFaultError::ContendedRetry),
            STATE_SEALED => {
                if slot
                    .state
                    .compare_exchange(
                        STATE_SEALED,
                        STATE_DECRYPTING,
                        Ordering::Acquire,
                        Ordering::Acquire,
                    )
                    .is_err()
                {
                    if slot.state.load(Ordering::Acquire) == STATE_RESIDENT {
                        return Ok(FaultResolution::AlreadyResident {
                            plain_pfn: slot.ticket.load_resident_pfn(),
                        });
                    }
                    return Err(PagerFaultError::ContendedRetry);
                }

                let ticket = slot.ticket.load_ticket();
                match materializer.materialize_page(&ticket, dst_pfn, hot_line) {
                    Ok(()) => {
                        slot.ticket.store_resident_pfn(dst_pfn);
                        slot.state.store(STATE_RESIDENT, Ordering::Release);
                        Ok(FaultResolution::Materialized { plain_pfn: dst_pfn })
                    }
                    Err(e) => {
                        slot.state.store(STATE_SEALED, Ordering::Release);
                        Err(e)
                    }
                }
            }
            _ => Err(PagerFaultError::UnmappedSlot),
        }
    }

    pub fn materialize_retiring_generation<M: SealedFrameMaterializer>(
        &self,
        mount_id: u16,
        retiring_gen: u32,
        materializer: &M,
    ) -> Result<usize, PagerFaultError> {
        let mut drained = 0usize;
        for slot in &self.slots {
            if slot.state.load(Ordering::Acquire) != STATE_SEALED {
                continue;
            }
            if slot
                .state
                .compare_exchange(
                    STATE_SEALED,
                    STATE_DECRYPTING,
                    Ordering::Acquire,
                    Ordering::Relaxed,
                )
                .is_ok()
            {
                let ticket = slot.ticket.load_ticket();
                if ticket.mount_id == mount_id && ticket.key_gen == retiring_gen {
                    materializer.materialize_page(&ticket, ticket.cipher_pfn, 0)?;
                    slot.ticket.store_resident_pfn(ticket.cipher_pfn);
                    slot.state.store(STATE_RESIDENT, Ordering::Release);
                    drained += 1;
                } else {
                    slot.state.store(STATE_SEALED, Ordering::Release);
                }
            }
        }
        Ok(drained)
    }
}
```

---

## 13. Kernel Pager Bridge (`port/src/pager_bridge.rs`)

```rust
#![no_std]
#![forbid(unsafe_code)]

use crypto::lane::{AeadPrimitives, MeshLane, ScrubBytes};
use ds::aead_pager::{
    AeadBackingTable, PagerFaultError, SealedFrameMaterializer, SealedPageTicket, PAGE_SIZE,
};

use crate::mesh_mux::{MeshSessionMux, VerifiedHeader};
use crate::wire_aead::{FrameFlags, Opcode, WireError};

pub trait ArchFaultCommit {
    fn read_cipher_frame(&self, cipher_pfn: u32, out_4k: &mut [u8; PAGE_SIZE]);
    fn commit_dual_path_and_scrub(
        &self,
        dst_pfn: u32,
        plain_4k: &[u8; PAGE_SIZE],
        hot_cache_line: usize,
    );
}

pub fn ingest_bulk_pages_zero_copy<C: AeadPrimitives, const PAGES: usize>(
    crypto: &C,
    mount_id: u16,
    mux: &mut MeshSessionMux,
    verified: &VerifiedHeader,
    full_packet: &mut [u8],
    dma_page_pfns: &[u32],
    base_vpage_idx: usize,
    backing: &AeadBackingTable<PAGES>,
) -> Result<usize, WireError> {
    let flags = FrameFlags(verified.header.flags);
    if !flags.is_page_aligned() {
        return Err(WireError::InvalidFrameFlags(flags.0));
    }
    let op = Opcode::from_u8(verified.header.msg_type)?;
    let param_len = match op {
        Opcode::Rread => 4,
        Opcode::Rstream => 20,
        _ => return Err(WireError::InvalidOpcode(verified.header.msg_type)),
    };

    // Verify 32-byte Keyed BLAKE3 Payload MAC WITHOUT decrypting the 4KB DMA pages
    mux.finalize_ingress_packet(crypto, MeshLane::BulkPage, verified, full_packet, false, param_len)?;

    // Decrypt ONLY the parameter block (`count_le` / `StreamParamBlock`) at ChaCha20 block counter 0
    let seq = verified.header.seq_nonce();
    let rx_keys = &mux.rx_lanes[MeshLane::BulkPage as usize].keys;
    let nonce = rx_keys.build_nonce(seq);
    let pstart = verified.ciphertext_offset;
    crypto.chacha20_xor(
        rx_keys.cipher_key.expose(),
        &nonce,
        0,
        &mut full_packet[pstart..pstart + param_len],
    );

    let data_bytes = verified.ciphertext_len - param_len;
    let num_pages = data_bytes / PAGE_SIZE;
    if dma_page_pfns.len() < num_pages {
        return Err(WireError::BufferTooSmall);
    }

    let rx_gen = mux.rx_gen;
    for (idx, &pfn) in dma_page_pfns.iter().take(num_pages).enumerate() {
        let ticket = SealedPageTicket {
            mount_id,
            lane_id: MeshLane::BulkPage as u8,
            flags: 0,
            key_gen: rx_gen,
            packet_seq: seq,
            pkt_page_idx: idx as u32,
            cipher_pfn: pfn,
        };
        let _ = backing.stage_verified_ciphertext(base_vpage_idx + idx, ticket);
    }
    Ok(num_pages)
}

pub struct MuxPageMaterializer<'a, C: AeadPrimitives, A: ArchFaultCommit> {
    pub mount_id: u16,
    pub mux: &'a MeshSessionMux,
    pub crypto: &'a C,
    pub arch: &'a A,
}

impl<'a, C: AeadPrimitives, A: ArchFaultCommit> SealedFrameMaterializer
    for MuxPageMaterializer<'a, C, A>
{
    fn materialize_page(
        &self,
        ticket: &SealedPageTicket,
        dst_pfn: u32,
        hot_cache_line: usize,
    ) -> Result<(), PagerFaultError> {
        if ticket.mount_id != self.mount_id || ticket.key_gen != self.mux.rx_gen {
            return Err(PagerFaultError::SessionClosedOrGenerationScrubbed);
        }
        let lane = MeshLane::from_u8(ticket.lane_id)
            .ok_or(PagerFaultError::SessionClosedOrGenerationScrubbed)?;

        let mut scratch = ScrubBytes::new([0u8; PAGE_SIZE]);
        let mut page_buf = *scratch.expose();
        self.arch.read_cipher_frame(ticket.cipher_pfn, &mut page_buf);

        // Decrypt single 4KB page at exact ChaCha20 block counter 1 + 64 * pkt_page_idx
        self.mux.decrypt_single_dma_page(
            self.crypto,
            lane,
            ticket.packet_seq,
            ticket.pkt_page_idx,
            &mut page_buf,
        );

        self.arch.commit_dual_path_and_scrub(dst_pfn, &page_buf, hot_cache_line.min(63));

        for b in &mut page_buf {
            *b = 0;
        }
        core::hint::black_box(&page_buf);
        scratch.scrub();
        Ok(())
    }
}
```

---

## 14. Symmetric `x86_64` & `aarch64` Dual-Path Store & SIMD Scrub (`{x86_64,aarch64}/src/aead_fault.rs`)

Record both routines in `UNSAFE-AUDIT.md` alongside their alignment and register-scrubbing invariants.

### `x86_64/src/aead_fault.rs`

```rust
#![no_std]

#[cfg(target_arch = "x86_64")]
pub unsafe fn commit_page_x86_64(dst_kaddr: *mut u8, plain: &[u8; 4096], hot_line: usize) {
    use core::arch::x86_64::{
        __m256i, _mm256_loadu_si256, _mm256_store_si256, _mm256_stream_si256, _mm_sfence,
    };

    // SAFETY: `dst_kaddr` points to a valid 4KB-aligned kernel direct-map frame (`align(4096)`),
    // guaranteeing 32-byte alignment for every 64-byte cache line (`line * 64`).
    for line in 0..64 {
        let off = line * 64;
        let s0 = plain.as_ptr().add(off) as *const __m256i;
        let s1 = plain.as_ptr().add(off + 32) as *const __m256i;
        let d0 = dst_kaddr.add(off) as *mut __m256i;
        let d1 = dst_kaddr.add(off + 32) as *mut __m256i;

        let v0 = _mm256_loadu_si256(s0);
        let v1 = _mm256_loadu_si256(s1);
        if line == hot_line {
            _mm256_store_si256(d0, v0);
            _mm256_store_si256(d1, v1);
        } else {
            _mm256_stream_si256(d0, v0);
            _mm256_stream_si256(d1, v1);
        }
    }
    _mm_sfence();

    core::arch::asm!(
        "vpxor ymm0, ymm0, ymm0",
        "vpxor ymm1, ymm1, ymm1",
        "vpxor ymm2, ymm2, ymm2",
        "vpxor ymm3, ymm3, ymm3",
        "vpxor ymm4, ymm4, ymm4",
        "vpxor ymm5, ymm5, ymm5",
        options(nomem, nostack)
    );
}
```

### `aarch64/src/aead_fault.rs`

```rust
#![no_std]

#[cfg(target_arch = "aarch64")]
pub unsafe fn commit_page_aarch64(dst_kaddr: *mut u8, plain: &[u8; 4096], hot_line: usize) {
    // SAFETY: `dst_kaddr` is a 4KB-aligned direct-mapped physical frame; `stp` places `hot_line`
    // in L1 while `stnp` streams the remaining 63 lines non-temporally, followed by `dmb ish`
    // and NEON register scrubbing prior to `eret`.
    for line in 0..64 {
        let src = plain.as_ptr().add(line * 64);
        let dst = dst_kaddr.add(line * 64);
        if line == hot_line {
            core::arch::asm!(
                "ldp q0, q1, [{src}]",
                "ldp q2, q3, [{src}, #32]",
                "stp q0, q1, [{dst}]",
                "stp q2, q3, [{dst}, #32]",
                src = in(reg) src,
                dst = in(reg) dst,
                out("v0") _, out("v1") _, out("v2") _, out("v3") _,
                options(nostack)
            );
        } else {
            core::arch::asm!(
                "ldp q0, q1, [{src}]",
                "ldp q2, q3, [{src}, #32]",
                "stnp q0, q1, [{dst}]",
                "stnp q2, q3, [{dst}, #32]",
                src = in(reg) src,
                dst = in(reg) dst,
                out("v0") _, out("v1") _, out("v2") _, out("v3") _,
                options(nostack)
            );
        }
    }
    core::arch::asm!(
        "dmb ish",
        "eor v0.16b, v0.16b, v0.16b",
        "eor v1.16b, v1.16b, v1.16b",
        "eor v2.16b, v2.16b, v2.16b",
        "eor v3.16b, v3.16b, v3.16b",
        "eor v4.16b, v4.16b, v4.16b",
        "eor v5.16b, v5.16b, v5.16b",
        options(nostack)
    );
}
```

---

## 15. Build Parity, Two-VM `virtio-net` Harness & Verification Gates

### A. Symmetric `xtask` Build Commands
Register `factotum` in `xtask` for both architectures simultaneously so `x86_64` and `aarch64` stay in lockstep:

```sh
cargo xtask std --arch x86-64 --program factotum
cargo xtask std --arch aarch64 --program factotum
```

### B. Unprivileged Two-QEMU `virtio-net` Gate Topology (`gates/` & `flake.nix`)
Link two `-smp 2` QEMU instances over a loopback UDP socket bus without host root privileges:

* **Node A (Exporter, `10.9.0.1`):**
  ```sh
  qemu-system-x86_64 -M q35 -smp 2 -m 512M \
    -netdev socket,id=mesh0,udp=127.0.0.1:19565,localaddr=127.0.0.1:19564 \
    -device virtio-net-pci,netdev=mesh0,mac=52:54:00:09:00:01 ...
  ```
  Boots `factotum`, loads `!priv=<K_A>`, pins `node=<NodeId(K_B)> rs=<pub(K_B)>`, announces `/net/tcp!*!564`, and attaches accepted channels to `exportfs`.

* **Node B (Client, `10.9.0.2`):**
  ```sh
  qemu-system-x86_64 -M q35 -smp 2 -m 512M \
    -netdev socket,id=mesh0,udp=127.0.0.1:19564,localaddr=127.0.0.1:19565 \
    -device virtio-net-pci,netdev=mesh0,mac=52:54:00:09:00:02 ...
  ```
  Boots `factotum`, loads `!priv=<K_B>`, pins `node=<NodeId(K_A)> rs=<pub(K_A)>`, dials `/net/tcp!10.9.0.1!564`, mounts `/n/remote` via `devmnt`, and executes `/n/remote/bin/rhello` directly across `MeshLane::BulkPage`.

  *(Mirror identically on `qemu-system-aarch64 -M virt -smp 2` using `virtio-net-device`.)*

### C. Required Gate Test Pins
1. `aead_transport_header_mac_rejects_oversized_msize_before_alloc` — confirms Stage 1 rejects tampered `Size` fields using only the first `28 + ext_len + 16` bytes prior to `UninitializedFrame` allocation.
2. `aead_transport_lanes_derive_disjoint_keystreams_at_seq_zero` — confirms `Control`, `Metadata`, and `BulkPage` produce disjoint keystreams and nonces at `seq_nonce = 0`.
3. `aead_transport_datagram_replay_window_accepts_reordered_4k_pages` — shuffles 32 `Rread`/`Rstream` datagrams and verifies `ReplayWindow` + `decrypt_single_dma_page` reconstruct the target segment on both `x86_64` and `aarch64`.
4. `noise_ik_roundtrip_derives_matching_session_secret_and_cap_token` — confirms `InitiatorHandshake` and `ResponderHandshake` derive identical $S_{\text{session}}$ secrets and reject single-bit tampering on `es`, `s`, `ss`, `ee`, `se`, or `psk`.
5. `factotum_ctl_never_echoes_bang_prefixed_private_fields` — confirms reading `/mnt/factotum/ctl` omits `!priv` and `!psk`.
6. `aead_pager_smp_rfstack_contended_fault_decrypts_once` — spawns two `RFMEM | RFSTACK` threads faulting concurrently on one `SealedPageTicket` slot and verifies ChaCha20 decryption executes once.
7. `aead_pager_rekey_marker_drains_retiring_generation_frames` — stages 16 unfaulted `BulkPage` frames under generation `0`, runs an in-band `Trekey(MARKER)` cutover (`rekey_threshold = 8`) to generation `1`, and verifies `materialize_retiring_generation` preserves all 16 pages before generation `0` RX keys scrub.
8. `aead_exportfs_two_vm_virtionet_mount_and_exec` — end-to-end two-QEMU gate mounting `/n/remote` over `virtio-net` and demand-paging a remote `libstd_r9` binary on both `x86_64` and `aarch64`.