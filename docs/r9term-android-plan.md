# Plan r9 Mobile Terminal (`r9term`) & Camera QR `MeshCert` Enrollment Specification

**Document Path:** `docs/r9term-android-plan.md`  
**Target Subsystem:** `tools/r9term/` (Shared `#![no_std]` Wire/Crypto Core + Android NDK/Kotlin Host)  
**Wire Dialect:** `9P2000.aead` (`Noise_IKpsk2`, `EXT_CAP_TOKEN`, Multi-Lane Transport) + Optional Legacy `9P2000` (`rcpu`) Fallback  
**Safety Contract:** `#![forbid(unsafe_code)]` across all protocol, VFS, enrollment, and rasterization crates; audited `unsafe` confined strictly to `r9term-android-ffi` (`UNSAFE-AUDIT.md`)

> **Codebase Alignment Note (2026-12-11):** `crypto/` (`lane`, `noise_ik`, `cert`) and `port/src/chan/` (`wire`, `tlv`, `msg`, `transport` multi-lane `Session`) are already landed on `main` (Phase 6 Wave 1, `06-03`–`06-05`), so `tools/r9term/` can be built **in parallel** with Phases 6 Waves 2–4, 7–8, and 10–12. In the listings below, `ScrubBytes<32>` maps to `zeroize::Zeroizing<[u8; 32]>`, `AeadPrimitives` maps to `crypto::cert` / `crypto::noise_ik` / `crypto::mac::Blake3` / `crypto::lane`, `wire_aead`/`wire_tlv` live in `port/src/chan/{wire,tlv}.rs`, and `FID_CURRENT = 0xFFFF_FFFE` (`AFID_REKEY = 0xFFFF_FFFD`). Companion specs: `docs/domctl-qr-invite-design.md`, `docs/enrollsrv-claim-responder-design.md`, `docs/cert-verify-chain-design.md`, `docs/r9term-devdraw-wgpu-design.md`, `docs/r9term-handshake-r9cpu-design.md`, `docs/r9term-chord-design.md`, `docs/cpusrv-r9cpu-daemon-design.md`.

---

## 1. Executive Overview

In Plan 9 and **Plan r9**, a graphical terminal (`drawterm`) is not a passive remote-desktop viewer: it is a **bidirectional 9P resource multiplexor**. When **`r9term`** on an Android phone or tablet connects to a remote `r9` compute or edge node (`cpu01`, `edge01`, or a local workstation over `/net/tcp` or `/net/mesh`), it simultaneously:

1. **Consumes** remote compute, storage (`fossil` / `venti`), and graphical desktop streams (`rio`, `acme`, `chat-rs`) over an authenticated `9P2000.aead` channel.
2. **Exports** the Android device's screen (`/dev/draw`), touch/stylus/keyboard input (`/dev/mouse`, `/dev/cons`), clipboard (`/dev/snarf`), low-latency `AAudio` streams (`/dev/audio`), Storage Access Framework folders (`/android/storage/*`), cameras, GPS/IMU sensors, and push notifications back into the remote session's private namespace at `/mnt/term`.
3. **Bootstraps Mesh Identity via Camera QR Enrollment:** Eliminates manual hex-key copying on mobile devices by scanning an authority-issued or HTTPS-generated **QR Enrollment Invitation (`r9enroll://` / `R9QR1`)**, generating a fresh domain-isolated X25519 identity inside Android's hardware-backed Keystore, completing `MeshCert` issuance, and proving key possession on the first 1-RTT `Noise_IKpsk2` mount.

### Canonical Wire Naming Policy

Because `9P2000.aead` is the single de facto wire protocol for Plan r9 (with no deployed legacy encrypted wire dialect), all shared and host modules use canonical, versionless module and type names matching `port/` and `crypto/`:

| Subsystem | Canonical Module | Canonical Types & Domain Separators |
| :--- | :--- | :--- |
| **AEAD Wire Envelope** | `wire_aead.rs` | `AeadHeader` (28 B), `StatelessCap` (36 B), `STATELESS_CAP_LEN`, `b"r9 hdr mac"`, `b"r9 pkt mac"` |
| **Extension TLV Codec** | `wire_tlv.rs` | `EXT_CAP_TOKEN` (`0x0002`), `EXT_QID_VOLATILITY` (`0x0004`), `EXT_STREAM_PRIO` (`0x0008`), `EXT_OBINARY` (`0x0010`) |
| **Mesh Credentials** | `crypto::cert` | `MeshCert` (152 B), `CertFlags` (`NODE \| USER \| AUTHORITY`), `b"r9 mesh authdom"`, `b"r9 mesh node id"` |
| **Discovery Beacons** | `beacon.rs` | `MeshBeaconV1` (208 B, `b"R9MSH1"`), `b"r9 mesh beacon sig"` |

---

## 2. Mobile `rio` User Experience & Adaptive Layout

Classic `rio` and `acme` assume a 3-button mouse and right-click sweeping menus, which must adapt cleanly across pocket screens, foldables, tablets, and external USB-C/DeX monitors without losing authentic Plan 9 muscle memory.

```text
┌─────────────────────────────────────────────────────────────────────────┐
│ [1: local] [2: @cpu01 ● 14ms] [3: @acme.r9 ● 38ms]   [+ QR] [+ Mesh]    │ <- vdbar Strip
├─────────────────────────────────────────────────────────────────────────┤
│ ┌─ acme: /usr/larry/src/port/exportfs.rs ─────────────────────────────┐ │
│ │ File ▾ | Put | Get | Zerox | Look _____________                     │ │
│ ├─────────────────────────────────────────────────────────────────────┤ │
│ │  142 │ pub fn dispatch_aead_frame(&mut self, hdr: &AeadHeader) {    │ │
│ │  143 │     let lane = hdr.lane();                                   │ │
│ │  144 │     ...                                                      │ │
│ └─────────────────────────────────────────────────────────────────────┘ │
├─────────────────────────────────────────────────────────────────────────┤
│  [B1]  [B2:Exec]  [B3:Look] │ Esc  Tab  Ctrl  Del │ ← ↑ ↓ → │ [Snarf]   │ <- Chord Bar
├─────────────────────────────────────────────────────────────────────────┤
│                    Android Soft IME / Hardware Keyboard                 │
└─────────────────────────────────────────────────────────────────────────┘
```

1. **Top Virtual Desktop & Mesh Session Strip (`vdbar` Mobile):**
   * Mirrors `sys/src/cmd/vdbar/` slot states (`local`, `remote`, `remote-stale`, `remote-disc`) with live RTT/health indicators.
   * **`[+ QR]` Action Pill:** Launches the native Camera2 QR scanner overlay to enroll into a new `r9` domain (`da01` / `domctl` terminal QR or company HTTPS sign-up QR).
   * **`[+ Mesh]` Action Pill:** Lists LAN peers discovered via `MeshBeaconV1` (`239.9.9.9:9999` / `[ff02::9:9]:9999`) alongside saved WAN bookmarks.
2. **Adaptive `rio` Workspace Canvas:**
   * **Phone / Portrait Mode (Tiled & Stackable):** Windows default to full-width tiled or swipeable panes while preserving `rio`'s teal/cream focus borders and Hold-Mode terminal scrolling.
   * **Tablet / Bluetooth Mouse / Stylus / External Display Mode:** Full classic `rio` freeform window sweeping (`New`, `Resize`, `Move`, `Delete`, `Hide`). Stylus barrel buttons map to `B2` (`Execute`), and two-finger tap maps to `B3` (`Plumb`/`Look`).
3. **Touch-to-Plan-9 Chord Accessory Bar:**
   * Bridges single-finger touch screens to 3-button mouse chords (`1+2` Cut/Snarf, `1+3` Paste, `B2` Execute, `B3` Look/Plumb).
   * Holding a text selection with one finger (`B1 = 1`) and tapping `[B2]` or `[B3]` on the accessory bar emits an authentic intermediate 49-byte `/dev/mouse` `'m'` packet with `buttons = 3` (`1|2`, Cut) or `buttons = 5` (`1|4`, Paste) at the active `(x, y)` coordinate prior to button release.

---

## 3. Monorepo Workspace & Crate Architecture

To share `r9`'s `#![no_std]` cryptographic and wire-framing primitives directly without code duplication, the pure-Rust `wire_aead.rs` and `wire_tlv.rs` codecs live in a shared `#![no_std]` workspace crate (or re-exported via `crypto/`), while `tools/r9term/` isolates all Android JNI/NDK `unsafe` blocks inside `r9term-android-ffi`.

```text
tools/r9term/
├── .cargo/
│   └── config.toml                 # 16 KB ELF page alignment (`-Wl,-z,max-page-size=16384`)
├── Cargo.toml                      # Workspace referencing ../../crypto & ../../ds
├── crates/
│   ├── r9term-proto/               # #![no_std], #![forbid(unsafe_code)]
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── wire_aead.rs        # Canonical 28B AeadHeader & 36B StatelessCap codec
│   │       ├── wire_tlv.rs         # Canonical EXT_CAP_TOKEN, EXT_QID_VOLATILITY, EXT_OBINARY
│   │       ├── mux.rs              # Bidirectional multi-lane mux (Control, Metadata, BulkPage)
│   │       ├── handshake.rs        # Initiator Noise_IKpsk2 + r9cpu reverse-mount role flip
│   │       ├── qr_enroll.rs        # Binary/Base64URL R9QR1 payload parser, SAS & bundle verifier
│   │       └── legacy_rcpu.rs      # Optional 9front rcpu / plain 9P2000 compatibility mode
│   │
│   ├── r9term-draw/                # #![forbid(unsafe_code)]
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── devdraw_srv.rs      # Server-side /dev/draw ('b','d','y','f','v') interpreter
│   │       ├── rrf1_stream.rs      # GPUI.2b `RRF1` dirty-rect Tstream decoder & `RRI1` input encoder
│   │       ├── atlas.rs            # Subfont GREY8 mask cache & dirty-rectangle coalescer
│   │       └── chord.rs            # Touch + B1/B2/B3 bar -> Plan 9 49-byte mouse chord machine
│   │
│   ├── r9term-vfs/                 # #![forbid(unsafe_code)]
│   │   └── src/
│   │       ├── lib.rs              # `Term9pServer`, sharded FidTable, Tflush AbortHandle registry
│   │       ├── compound.rs         # Prefix-atomic Tcompound (130) / Rcompound (131) FID_CURRENT engine
│   │       └── devs/
│   │           ├── mod.rs          # Safe `PlatformHost` trait & synthetic QID router
│   │           ├── draw_wsys.rs    # /dev/draw/{new,<n>/data,ctl,refresh} & /dev/wsys
│   │           ├── input.rs        # /dev/mouse (49B 'm'/'r'), /dev/cons (UTF-8), /dev/consctl
│   │           ├── snarf.rs        # /dev/snarf <-> Android ClipboardManager
│   │           ├── audio.rs        # /dev/audio & /dev/audioctl PCM ringbuffers
│   │           ├── saf_fs.rs       # /android/storage/* over detached SAF ParcelFileDescriptors
│   │           └── bridge_devs.rs  # /android/{camera, sensors, power, notify, intent}
│   │
│   └── r9term-android-ffi/         # cdylib (`libr9term_android.so`) — SOLE crate allowing `unsafe`
│       └── src/
│           ├── lib.rs              # JNI_OnLoad, cached GlobalRef handles, panic -> Logcat hook
│           ├── jni_api.rs          # `Java_io_r9_term_NativeBridge_*` entry points (session + QR)
│           ├── qr_decode.rs        # Pure-Rust `rqrr` grayscale luminance QR decoder on Camera2 Y-plane
│           ├── surface_vk.rs       # ANativeWindow -> wgpu Vulkan dirty-rect presenter
│           ├── aaudio_io.rs        # Lock-free SPSC PCM rings <-> NDK AAudio low-latency streams
│           └── saf_fd.rs           # `OwnedFd` wrapper for detached ContentResolver FDs
│
└── android-app/                    # Kotlin + Jetpack Compose shell & ForegroundService
    ├── app/build.gradle.kts        # Invokes `cargo ndk -t arm64-v8a -t x86_64`
    └── app/src/main/kotlin/io/r9/term/
        ├── R9SessionService.kt     # ForegroundService (connectedDevice) holding network wake lock
        ├── NativeBridge.kt         # `external fun` declarations & HostCallbacks implementation
        ├── RioSurfaceView.kt       # SurfaceHolder.Callback2 + MotionEvent / KeyEvent / IME capture
        ├── ChordAccessoryBar.kt    # Compose bar: [B1] [B2] [B3] | Esc Tab Ctrl Del | Snarf | vdbar
        ├── QrEnrollScannerSheet.kt # CameraX / Camera2 YUV_420_888 viewfinder + SAS confirmation card
        ├── KeystoreFactotum.kt     # Hardware Android Keystore AES-256-GCM envelope for domain keys
        └── SafBroker.kt            # DocumentFile walker & `openFileDescriptor(mode).detachFd()`
```

### Workspace Manifest & 16 KB Page-Size Android Linker Configuration

```toml
# tools/r9term/Cargo.toml
[workspace]
resolver = "2"
members = [
    "crates/r9term-proto",
    "crates/r9term-draw",
    "crates/r9term-vfs",
    "crates/r9term-android-ffi",
]

[workspace.dependencies]
crypto = { path = "../../crypto", default-features = false }
ds = { path = "../../ds", default-features = false }
rqrr = { version = "0.8", default-features = false } # Pure-Rust QR detector/decoder (zero C/ZXing)
tokio = { version = "1.43", features = ["rt-multi-thread", "net", "sync", "time", "io-util"] }
jni = { version = "0.21", default-features = false }
ndk = { version = "0.9", features = ["native_window", "hardware_buffer", "media"] }
oboe = { version = "0.6", features = ["shared-stdcxx"] }
wgpu = { version = "24.0", default-features = false, features = ["vulkan", "gles"] }
```

```toml
# tools/r9term/.cargo/config.toml
[target.'cfg(target_os = "android")']
rustflags = ["-C", "link-arg=-Wl,-z,max-page-size=16384"]
```

---

## 4. Camera QR Code `MeshCert` Enrollment Architecture

Typing a 64-hex-character public key, domain CA key, and responder `MeshCert` on a mobile glass keyboard is error-prone. `r9term` implements a native **Camera2 -> Pure-Rust `rqrr` -> Keystore Factotum** QR enrollment pipeline supporting both **LAN / Offline Authority Provisioning** (scanning a QR rendered on an administrator's `da01` / `rio` screen or printed badge) and **Public HTTPS Web Sign-Up** (scanning a QR displayed on `https://acme.com/signup`).

### 4.1 Two QR Enrollment Modes (`R9QR1` Wire Format)

A Version 12–17 Binary/Base64URL QR code comfortably carries 350–650 bytes at Medium error correction (`ECC-M`), which is large enough to hold complete binary `r9` Ed25519/X25519 keys and 152-byte `MeshCert` credentials in a single frame.

All enrollment QR codes encode an URI of the form `r9enroll://v1/<base64url_nopad(R9QrPayload)>`:

#### Mode A: Online One-Time Enrollment Ticket (`QR_KIND_TICKET = 0x01`, 164 bytes binary / ~220 chars Base64URL)
Used by a company website (`https://acme.com/signup` via `web01` + `enroll01`) or an interactive `domctl invite --qr` command on `da01`:
1. The administrator runs `domctl invite --user larry-phone --groups dev,pair_ab --ttl 300s --qr` (or the user logs into `https://acme.com/signup` and clicks **"Enroll r9term Mobile via QR"**).
2. The screen renders a compact QR containing:
   * `domain` (e.g., `lab.r9` or `acme.r9`)
   * `ca_kid` (`u16`) + `ca_ed25519_pub` (`32 B` root trust anchor)
   * `edge_node_id` (`16 B`) + `edge_x25519_pub` (`32 B` responder static key, solving the `Noise_IKpsk2` responder-key bootstrap without a prior mount)
   * `edge_dial` (e.g., `tcp!edge.acme.com!564` or `tcp!192.168.1.10!564`)
   * `enroll_url` or in-band `9P` enrollment endpoint + `one_time_token` (`32 B` single-use bearer nonce)
3. **Zero Private Key Exposure:** When `r9term` scans the QR, **the phone itself generates a fresh, domain-unique X25519 keypair (`!priv`, `pub`) in Rust `ScrubBytes<32>`** (preventing cross-domain `NodeId` correlation).
4. `r9term` displays a confirmation card showing the domain name and a **6-digit BLAKE3 Short Authentication String (SAS)** (`BLAKE3("r9 qr sas" || ca_pub || token)`), submits `static_x25519_pub` + `HMAC_BLAKE3(one_time_token, static_x25519_pub)` to the enrollment endpoint, and receives back:
   * User's signed 152-byte `MeshCert` (`CertFlags::NODE | CertFlags::USER`)
   * Optional 152-byte delegated `subca_cert` (`enroll01`) and 152-byte `edge_cert` (`edge01`)
5. **Cryptographic Proof-of-Possession (PoP):** `r9term` seals `!priv` and the verified `MeshCert` inside Android's hardware Keystore (`KeystoreFactotum`) and immediately executes a 1-RTT `Noise_IKpsk2` mount to `edge_dial`. Completing the `es` and `ss` Diffie-Hellman handshake proves possession of `!priv` and activates the account.

#### Mode B: Air-Gapped / Offline Sealed Bundle (`QR_KIND_OFFLINE_BUNDLE = 0x02`, 428 bytes binary / ~572 chars Base64URL)
Used in high-security or air-gapped labs (`Scenario 1A/1B` without internet/HTTPS):
1. The user optionally taps **"Show My Public Key QR"** in `r9term` (displaying their freshly generated 32-byte `static_x25519_pub` for `dom=lab.r9`), **or** `da01` mints a pre-keyed bootstrap bundle sealed under a 6-digit operator PIN (`ChaCha20` + `Keyed BLAKE3`).
2. `da01` signs the 152-byte `MeshCert` (`CertFlags::NODE | CertFlags::USER`), packs `ca_pub (32B) + user_cert (152B) + edge_cert (152B) + wrapped_priv_opt (32B) + dial_str`, and renders the QR directly in `rio` via `domctl qr-issue`.
3. `r9term` scans the QR offline, verifies `user_cert` and `edge_cert` Ed25519 signatures against `ca_pub`, seals the credentials in Android Keystore, and is ready to dial `cpu01` / `fossil01` immediately over local Wi-Fi or WireGuard.

```text
[da01 / web01 Screen]                       [r9term on Android]
  Displays R9QR1 QR  ─── Camera2 Y-Plane ──► rqrr Pure-Rust QR Decoder
                         (Zero JPEG alloc)           │
                                                     ▼
                                            Parse & Verify R9QrPayload
                                            Show Domain + 6-Digit SAS Prompt
                                                     │ (User Taps "Enroll")
                                                     ▼
                                            Generate Per-Domain X25519 Key
                                            in ScrubBytes<32> (Unlinkable)
                                                     │
              ◄── POST pub + HMAC(token, pub) ───────┘ (Mode A: Online Ticket)
  enroll01 signs 152B MeshCert
  (NODE | USER, groups_mask)
              ─── Return user_cert + edge_cert ─────► Verify Ed25519 Cert Chain
                                                      Seal !priv in Android Keystore
                                                     │
              ◄════ 1-RTT Noise_IKpsk2 Mount ════════╝ (Proves Possession of !priv
              ═════ Mounts /mnt/term & rio  ═════════►  & Starts Remote rio Session)
```

### 4.2 `#![no_std]` QR Payload Parser & Cert Verifier (`r9term-proto/src/qr_enroll.rs`)

```rust
// crates/r9term-proto/src/qr_enroll.rs
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crypto::lane::{AeadPrimitives, ScrubBytes};

pub const R9_QR_URI_PREFIX: &str = "r9enroll://v1/";
pub const R9_QR_MAGIC: [u8; 5] = *b"R9QR1";

pub const QR_KIND_TICKET: u8 = 0x01;
pub const QR_KIND_OFFLINE_BUNDLE: u8 = 0x02;

pub const MESH_CERT_LEN: usize = 152;

/// Parsed QR invitation for Mode A (Online Ticket) or Mode B (Air-Gapped Bundle).
#[derive(Clone, Debug)]
pub enum QrEnrollmentInvite {
    OnlineTicket {
        domain: String,
        ca_kid: u16,
        ca_ed25519_pub: [u8; 32],
        edge_node_id: [u8; 16],
        edge_x25519_pub: [u8; 32],
        one_time_token: [u8; 32],
        edge_dial: String,
        enroll_endpoint: String,
        sas_digits: u32,
    },
    OfflineBundle {
        domain: String,
        ca_kid: u16,
        ca_ed25519_pub: [u8; 32],
        user_cert: [u8; MESH_CERT_LEN],
        edge_cert: [u8; MESH_CERT_LEN],
        edge_dial: String,
        sas_digits: u32,
    },
}

/// Binary layout inside `base64url_nopad` payload:
///   [0..5]   magic       : *b"R9QR1"
///   [5]      kind        : 0x01 (Ticket) | 0x02 (OfflineBundle)
///   [6..8]   ca_kid      : u16 LE
///   [8..40]  ca_pub      : [u8; 32] Ed25519 Root Authority Public Key
///   [40]     dom_len     : u8
///   [41..41+dom_len]     : UTF-8 domain (e.g. "lab.r9" or "acme.r9")
///   Followed by kind-specific fixed fields & length-prefixed dial/URL strings.
pub fn parse_qr_uri<C: AeadPrimitives>(
    crypto: &C,
    uri: &str,
) -> Result<QrEnrollmentInvite, &'static str> {
    let b64 = uri
        .trim()
        .strip_prefix(R9_QR_URI_PREFIX)
        .ok_or("unrecognized QR URI scheme (expected r9enroll://v1/)")?;

    let raw = decode_base64url_nopad(b64)?;
    if raw.len() < 42 || raw[0..5] != R9_QR_MAGIC {
        return Err("invalid R9QR1 header magic");
    }

    let kind = raw[5];
    let ca_kid = u16::from_le_bytes([raw[6], raw[7]]);
    let mut ca_ed25519_pub = [0u8; 32];
    ca_ed25519_pub.copy_from_slice(&raw[8..40]);

    let dom_len = raw[40] as usize;
    if dom_len == 0 || dom_len > 64 || raw.len() < 41 + dom_len {
        return Err("invalid domain length in QR payload");
    }
    let domain = core::str::from_utf8(&raw[41..41 + dom_len])
        .map_err(|_| "non-UTF8 domain in QR")?;
    let mut cursor = 41 + dom_len;

    // Compute 6-digit Short Authentication String (SAS) over entire QR payload
    let sas_digits = compute_six_digit_sas(crypto, &raw);

    match kind {
        QR_KIND_TICKET => {
            if raw.len() < cursor + 16 + 32 + 32 + 2 {
                return Err("truncated QR_KIND_TICKET payload");
            }
            let mut edge_node_id = [0u8; 16];
            edge_node_id.copy_from_slice(&raw[cursor..cursor + 16]);
            cursor += 16;

            let mut edge_x25519_pub = [0u8; 32];
            edge_x25519_pub.copy_from_slice(&raw[cursor..cursor + 32]);
            cursor += 32;

            let mut one_time_token = [0u8; 32];
            one_time_token.copy_from_slice(&raw[cursor..cursor + 32]);
            cursor += 32;

            let (edge_dial, next) = read_lp_str(&raw, cursor)?;
            let (enroll_endpoint, _) = read_lp_str(&raw, next)?;

            Ok(QrEnrollmentInvite::OnlineTicket {
                domain: String::from(domain),
                ca_kid,
                ca_ed25519_pub,
                edge_node_id,
                edge_x25519_pub,
                one_time_token,
                edge_dial: String::from(edge_dial),
                enroll_endpoint: String::from(enroll_endpoint),
                sas_digits,
            })
        }
        QR_KIND_OFFLINE_BUNDLE => {
            if raw.len() < cursor + (MESH_CERT_LEN * 2) + 1 {
                return Err("truncated QR_KIND_OFFLINE_BUNDLE payload");
            }
            let mut user_cert = [0u8; MESH_CERT_LEN];
            user_cert.copy_from_slice(&raw[cursor..cursor + MESH_CERT_LEN]);
            cursor += MESH_CERT_LEN;

            let mut edge_cert = [0u8; MESH_CERT_LEN];
            edge_cert.copy_from_slice(&raw[cursor..cursor + MESH_CERT_LEN]);
            cursor += MESH_CERT_LEN;

            let (edge_dial, _) = read_lp_str(&raw, cursor)?;

            // Verify cert version (0x01) and NODE|USER role flags (0x03) before accepting
            if user_cert[0] != 0x01 || (user_cert[1] & 0x03) != 0x03 {
                return Err("offline user MeshCert missing NODE|USER flags");
            }
            if edge_cert[0] != 0x01 || (edge_cert[1] & 0x01) == 0 {
                return Err("offline edge MeshCert missing NODE flag");
            }

            Ok(QrEnrollmentInvite::OfflineBundle {
                domain: String::from(domain),
                ca_kid,
                ca_ed25519_pub,
                user_cert,
                edge_cert,
                edge_dial: String::from(edge_dial),
                sas_digits,
            })
        }
        _ => Err("unsupported R9QR1 enrollment kind"),
    }
}

/// Builds the authenticated enrollment request binding the phone's newly generated
/// static X25519 public key to the scanned one-time token via Keyed BLAKE3.
pub fn build_ticket_claim_body<C: AeadPrimitives>(
    crypto: &C,
    one_time_token: &[u8; 32],
    phone_static_x25519_pub: &[u8; 32],
) -> [u8; 64] {
    let mut token_key = ScrubBytes::new(*one_time_token);
    let mac = crypto.keyed_blake3(token_key.expose(), phone_static_x25519_pub);
    token_key.scrub();

    let mut out = [0u8; 64];
    out[0..32].copy_from_slice(phone_static_x25519_pub);
    out[32..64].copy_from_slice(&mac);
    out
}

fn compute_six_digit_sas<C: AeadPrimitives>(crypto: &C, payload: &[u8]) -> u32 {
    let mut sas_key = [0u8; 32];
    sas_key[..9].copy_from_slice(b"r9 qr sas");
    let digest = crypto.keyed_blake3(&sas_key, payload);
    let word = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);
    word % 1_000_000
}

fn read_lp_str(buf: &[u8], pos: usize) -> Result<(&str, usize), &'static str> {
    if pos >= buf.len() {
        return Err("unexpected EOF reading string length");
    }
    let len = buf[pos] as usize;
    let end = pos + 1 + len;
    if end > buf.len() {
        return Err("truncated length-prefixed string");
    }
    let s = core::str::from_utf8(&buf[pos + 1..end]).map_err(|_| "invalid UTF-8 string")?;
    Ok((s, end))
}

fn decode_base64url_nopad(input: &str) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4 + 1);
    let mut acc: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return Err("invalid character in base64url QR payload"),
        };
        acc = (acc << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}
```

### 4.3 Zero-Dependency Camera2 Y-Plane QR Decoder (`r9term-android-ffi/src/qr_decode.rs`)

Instead of bundling Google Play Services MLKit or Java ZXing, Android's `ImageAnalysis` (`YUV_420_888`) passes its 8-bit grayscale luminance plane (`Y` buffer, plane `0`) straight to Rust's pure-safe `rqrr` detector. No RGB conversion or JPEG compression occurs during live scanning:

```rust
// crates/r9term-android-ffi/src/qr_decode.rs
use rqrr::PreparedImage;

/// Scans an 8-bit grayscale Y-plane directly from Android Camera2 `YUV_420_888` Plane[0].
/// Respects `row_stride` padding added by hardware ISP buffers.
pub fn decode_luma_plane_r9qr(
    y_plane: &[u8],
    width: usize,
    height: usize,
    row_stride: usize,
) -> Option<String> {
    if width == 0 || height == 0 || y_plane.len() < row_stride.saturating_mul(height - 1) + width {
        return None;
    }

    let mut img = PreparedImage::prepare_from_greyscale(width, height, |x, y| {
        y_plane[y * row_stride + x]
    });

    for grid in img.detect_grids() {
        if let Ok((_meta, content)) = grid.decode() {
            if content.starts_with(r9term_proto::qr_enroll::R9_QR_URI_PREFIX) {
                return Some(content);
            }
        }
    }
    None
}
```

### 4.4 Hardware Keystore Envelope & Camera Scanner (`KeystoreFactotum.kt` & `QrEnrollScannerSheet.kt`)

Android's TEE / StrongBox Keystore does not natively execute `Noise_IKpsk2` (`X25519` + `ChaCha20` + `Keyed BLAKE3`). Instead, `KeystoreFactotum` generates a non-exportable hardware `AES-256-GCM` master wrapping key (`r9_factotum_wrap_v1`, optionally gated by `setUserAuthenticationRequired` biometric unlock) that seals each domain's 32-byte X25519 `!priv` key at rest. On session dial, `!priv` is unwrapped directly into a zeroized `ByteArray`, copied into Rust `ScrubBytes<32>`, and wiped in-place on the JVM side.

```kotlin
// android-app/app/src/main/kotlin/io/r9/term/KeystoreFactotum.kt
package io.r9.term

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

object KeystoreFactotum {
    private const val ANDROID_KEYSTORE = "AndroidKeyStore"
    private const val WRAP_KEY_ALIAS = "r9_factotum_master_wrap"

    private fun getOrCreateHardwareKey(): SecretKey {
        val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        (ks.getEntry(WRAP_KEY_ALIAS, null) as? KeyStore.SecretKeyEntry)?.let {
            return it.secretKey
        }
        val spec = KeyGenParameterSpec.Builder(
            WRAP_KEY_ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
            .apply { init(spec) }
            .generateKey()
    }

    /** Seals a 32-byte domain X25519 private key bound to `domain` as GCM AAD. */
    fun sealDomainPrivateKey(domain: String, rawPriv32: ByteArray): Pair<ByteArray, ByteArray> {
        require(rawPriv32.size == 32)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, getOrCreateHardwareKey())
        cipher.updateAAD(domain.encodeToByteArray())
        val ct = cipher.doFinal(rawPriv32)
        rawPriv32.fill(0) // Scrub plaintext key in JVM heap immediately
        return Pair(cipher.iv, ct)
    }

    /** Unwraps a 32-byte domain X25519 private key solely for JNI handoff into `ScrubBytes<32>`. */
    fun unwrapDomainPrivateKey(domain: String, iv: ByteArray, ciphertext: ByteArray): ByteArray {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, getOrCreateHardwareKey(), GCMParameterSpec(128, iv))
        cipher.updateAAD(domain.encodeToByteArray())
        return cipher.doFinal(ciphertext)
    }
}
```

### 4.5 Admin-Side QR Generation (`domctl invite --qr`)

On `da01` or `enroll01`, generating the terminal or GUI QR code requires no external image server:
* **In `rio` / `acme`:** `domctl invite --domain lab.r9 --user larry-mobile --groups dev,pair_ab --qr-draw` opens `/dev/draw/new` and paints crisp black-and-white replicated `fill_rect` modules directly onto the administrator's window alongside the 6-digit SAS verification code.
* **On Headless Console (`/dev/cons`):** `domctl invite ... --qr-utf8` emits Unicode half-block characters (`▀`, `▄`, `█`, ` `) so an operator over serial/SSH can scan the screen directly with `r9term`.

---

## 5. Android JNI / NDK Zero-Copy Bridge Architecture

Crossing the JVM/JNI boundary per pixel, per audio frame, or per 4 KB file block creates garbage-collection stalls. `r9term-android-ffi` separates **high-rate data planes** (handled natively via NDK C pointers and detached POSIX file descriptors) from **low-rate control planes** (handled via JNI upcalls):

| Plane | Subsystem | Crossing Mechanism | Memory / Copy Profile |
| :--- | :--- | :--- | :--- |
| **Display** | `/dev/draw` & `RRF1` | `ANativeWindow_fromSurface` passed on `surfaceChanged`; `wgpu` (Vulkan) uploads dirty rects directly to GPU swapchain | Zero JVM heap copies; dirty-rect upload only |
| **QR Vision** | `R9QR1` Scanner | Camera2 `YUV_420_888` Plane `0` direct `ByteBuffer` pointer read in-place by `rqrr` | Zero RGB/JPEG intermediate allocation |
| **Input** | `/dev/mouse`, `/dev/cons` | Direct JNI primitive calls (`jint`, `jlong`) pushing into lock-free input rings | Zero object allocations per touch/key event |
| **Audio** | `/dev/audio` | NDK `AAudio` real-time callback (`oboe`) draining/filling lock-free SPSC byte rings | Lock-free native memory; bypasses Java audio |
| **Storage** | `/android/storage/*` | Kotlin calls `contentResolver.openFileDescriptor(uri, mode).detachFd()` on `Topen`; Rust runs `pread`/`pwrite` on `OwnedFd` | Direct kernel fd I/O into `MeshLane::BulkPage` |
| **Secrets** | `KeystoreFactotum` | Hardware AES-256-GCM unwraps 32B `!priv` into Rust `ScrubBytes<32>`; JVM `ByteArray` zeroed before JNI return | Never stored unencrypted on flash |

### Safe Host Abstraction (`r9term-vfs/src/devs/mod.rs`)

```rust
// crates/r9term-vfs/src/devs/mod.rs
#![forbid(unsafe_code)]

use std::os::fd::OwnedFd;

#[derive(Clone, Debug)]
pub struct SafEntryMeta {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime_sec: u32,
    pub qid_hash: u64,
}

#[derive(Copy, Clone, Debug, Default)]
#[repr(C)]
pub struct SensorSnapshot {
    pub timestamp_ns: u64,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub accel_mg: [i16; 3],
    pub gyro_mdps: [i16; 3],
    pub battery_pct: u8,
    pub charging: u8,
}

pub trait PlatformHost: Send + Sync + 'static {
    fn get_clipboard(&self) -> Result<String, &'static str>;
    fn set_clipboard(&self, text: &str) -> Result<(), &'static str>;

    fn stat_saf_path(&self, rel_path: &str) -> Result<SafEntryMeta, &'static str>;
    fn list_saf_dir(&self, rel_path: &str) -> Result<Vec<SafEntryMeta>, &'static str>;
    /// Requests a detached native FD from Kotlin's `ContentResolver` (`"r"`, `"w"`, `"rw"`, `"rwt"`).
    fn open_saf_fd(&self, rel_path: &str, mode: u8, create: bool) -> Result<OwnedFd, &'static str>;

    fn read_sensors(&self) -> SensorSnapshot;
    /// Captures a single JPEG frame from `"back"` or `"front"` Camera2 lens, or scans a QR string.
    fn capture_jpeg(&self, lens: &str) -> Result<Vec<u8>, &'static str>;
    fn scan_qr_once(&self) -> Result<String, &'static str>;

    fn post_notification(&self, title: &str, body: &str) -> Result<(), &'static str>;
    fn launch_intent_uri(&self, uri_or_mime: &str) -> Result<(), &'static str>;
}
```

### Audited JNI Entry Points (`r9term-android-ffi/src/jni_api.rs`)

```rust
// crates/r9term-android-ffi/src/jni_api.rs
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::OnceLock;

use crypto::lane::ScrubBytes;
use jni::objects::{GlobalRef, JByteArray, JByteBuffer, JClass, JObject, JString, JValue};
use jni::{JNIEnv, JavaVM};
use ndk::native_window::NativeWindow;

use crate::qr_decode::decode_luma_plane_r9qr;
use crate::surface_vk::VulkanPresenter;
use r9term_draw::chord::{ChordButtonMask, MobileChordMachine};
use r9term_vfs::SessionRuntime;

static RUNTIME: OnceLock<SessionRuntime> = OnceLock::new();

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeScanCameraLumaQr<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    y_buffer: JByteBuffer<'local>,
    width: i32,
    height: i32,
    row_stride: i32,
) -> JString<'local> {
    let Ok(ptr) = env.get_direct_buffer_address(&y_buffer) else {
        return JObject::null().into();
    };
    let Ok(cap) = env.get_direct_buffer_capacity(&y_buffer) else {
        return JObject::null().into();
    };
    // SAFETY: `y_buffer` is a live direct `ByteBuffer` from Android `ImageProxy.PlaneProxy[0]`
    // pinned for the duration of this synchronous JNI call before `imageProxy.close()`.
    let y_slice = unsafe { core::slice::from_raw_parts(ptr, cap) };

    if let Some(uri) = decode_luma_plane_r9qr(
        y_slice,
        width.max(0) as usize,
        height.max(0) as usize,
        row_stride.max(0) as usize,
    ) {
        if let Ok(jstr) = env.new_string(uri) {
            return jstr;
        }
    }
    JObject::null().into()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeConnectSession(
    mut env: JNIEnv,
    _class: JClass,
    endpoint: JString,
    domain: JString,
    user: JString,
    unwrapped_priv_key: JByteArray,
    user_cert_bytes: JByteArray,
    edge_cert_bytes: JByteArray,
) -> i32 {
    let Ok(addr) = env.get_string(&endpoint).map(String::from) else { return -1 };
    let Ok(dom) = env.get_string(&domain).map(String::from) else { return -1 };
    let Ok(usr) = env.get_string(&user).map(String::from) else { return -1 };

    let mut priv_i8 = [0i8; 32];
    if env.get_byte_array_region(&unwrapped_priv_key, 0, &mut priv_i8).is_err() {
        return -2;
    }
    // Zeroize the JVM byte[] copy immediately before wrapping in Rust `ScrubBytes<32>`
    let zero_wipe = [0i8; 32];
    let _ = env.set_byte_array_region(&unwrapped_priv_key, 0, &zero_wipe);

    let mut priv_u8 = [0u8; 32];
    for i in 0..32 {
        priv_u8[i] = priv_i8[i] as u8;
        priv_i8[i] = 0;
    }
    let static_priv = ScrubBytes::new(priv_u8);
    priv_u8.fill(0);

    let user_cert = env.convert_byte_array(&user_cert_bytes).unwrap_or_default();
    let edge_cert = env.convert_byte_array(&edge_cert_bytes).unwrap_or_default();

    match RUNTIME.get().map(|rt| {
        rt.spawn_cpu_session(addr, dom, usr, static_priv, user_cert, edge_cert)
    }) {
        Some(Ok(session_id)) => session_id,
        _ => -3,
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeOnSurfaceChanged(
    env: JNIEnv,
    _class: JClass,
    surface: JObject,
    width: i32,
    height: i32,
    density_dpi: i32,
) {
    // SAFETY: `surface` is a valid `android.view.Surface` reference; `from_surface` retains `ANativeWindow`.
    let Some(window) = (unsafe { NativeWindow::from_surface(env.get_native_interface(), surface.as_raw()) }) else {
        return;
    };
    if let Some(rt) = RUNTIME.get() {
        rt.rebind_surface(VulkanPresenter::new(window, width as u32, height as u32), density_dpi);
        rt.input_hub().notify_resize(width, height);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeOnTouchOrMouse(
    _env: JNIEnv,
    _class: JClass,
    action: i32,
    x: i32,
    y: i32,
    hw_button_state: i32,
    chord_bar_mask: i32,
    msec: i64,
) {
    if let Some(rt) = RUNTIME.get() {
        let pkt = MobileChordMachine::translate(
            action,
            x,
            y,
            hw_button_state,
            ChordButtonMask::from_bits_truncate(chord_bar_mask as u8),
            msec as u32,
        );
        rt.input_hub().push_mouse_event(pkt);
    }
}
```

---

## 6. `/mnt/term` `9P2000.aead` Device Server Layout

### 6.1 Connection & Reverse-Mount Role Inversion (`r9cpu`)

1. **Outbound Dial & 1-RTT Handshake:** `r9term` dials `cpu01:564` (or `edge01:564`) and executes Initiator `Noise_IKpsk2`:
   * **Message 1 (296 B, `-> e, es, s, ss`):** Sends ephemeral `e`, encrypted static public key `s`, and the 168-byte `ClientAuthPayload` containing the QR-enrolled 152-byte `MeshCert` (`CertFlags::NODE | CertFlags::USER`).
   * **Message 2 (112 B, `<- e, ee, se, psk`):** Receives responder ephemeral `e` and the 48-byte `CapGrant` (`EXT_CAP_TOKEN`), deriving `S_session = HKDF-Expand(ck, "9P2000.aead S_session", 32)`.
2. **Multiplexed Reverse Export (`/mnt/term`):** After opening `/mnt/cpu/ctl`, the authenticated channel splits into two logical directions over `MeshLane::{Control, Metadata, BulkPage}`:
   * **Forward Desktop Stream (Optional `GPUI.2b` Mode):** Consumes `RRF1` dirty-rectangle streams from a persistent remote `rio` virtual desktop (`/dev/wsys/vdesk`).
   * **Reverse Terminal Mount (`drawterm` Mode):** `cpu01`'s `devmnt` mounts the incoming `r9term` responder onto `/mnt/term` inside a newly forked user namespace (`rfork(RFNAMEG | RFPROC)`), and `/rc/bin/cpurc` binds the phone's devices into place:

```rc
# Executed automatically on cpu01 for the incoming r9term session:
bind -b /mnt/term/dev /dev
bind -c /mnt/term/android /n/android
rio -i 'acme &'
```

### 6.2 Synthetic QID Hierarchy, Volatility & Multi-Lane Routing

`r9term-vfs` partitions 64-bit `Qid.path` identifiers into an upper 8-bit **Device Class Tag** (`path >> 56`) and a lower 56-bit **Node / Instance ID**, tagging each file with `EXT_QID_VOLATILITY` (`QTVOLATILE` vs. `QTLEASED`) and routing payloads across `MeshLane::{Control, Metadata, BulkPage}` so a 12 MB photo copy or audio stream never blocks `acme` typing:

```text
/mnt/term/                              (0x00_000000000000, QTDIR)
├── dev/                                (0x01_000000000000, QTDIR)
│   ├── cons                            (0x01_0001, QTVOLATILE | Metadata)  UTF-8 runes / stdout sink
│   ├── consctl                         (0x01_0002, QTVOLATILE | Control)   "rawon" / "rawoff" / "holdon"
│   ├── mouse                           (0x01_0003, QTVOLATILE | Metadata)  49B 'm'/'r' records; write warps cursor
│   ├── cursor                          (0x01_0004, QTVOLATILE | Metadata)  2x16x16 Plan 9 cursor bitmask
│   ├── snarf                           (0x01_0005, QTVOLATILE | Metadata)  UTF-8 synced with Android ClipboardManager
│   ├── label                           (0x01_0006, QTVOLATILE | Metadata)  Updates session pill in Android vdbar
│   ├── audio                           (0x02_0001, QTVOLATILE | BulkPage)  S16LE 48kHz stereo PCM <-> NDK AAudio
│   ├── audioctl                        (0x02_0002, QTVOLATILE | Control)   rate, volume, mic-enable, hw-delay-ms
│   ├── draw/                           (0x03_0000, QTDIR)
│   │   ├── new                         (0x03_0001, QTVOLATILE | Metadata)  Clone-on-open -> allocates client slot <n>
│   │   └── <n>/
│   │       ├── ctl                     (0x03_1000|n, QTVOLATILE | Metadata) 12x12B screen descriptor ("x8r8g8b8")
│   │       ├── data                    (0x03_2000|n, QTVOLATILE | BulkPage) Binary draw(3) opcodes ('b','d','y','f','v')
│   │       ├── colormap                (0x03_3000|n, QTVOLATILE | Metadata) RGBV palette table
│   │       └── refresh                 (0x03_4000|n, QTVOLATILE | Metadata) Backing-store refresh rectangles
│   └── wsys/                           (0x04_0000, QTDIR)                  Multi-window export for local-rio mode
│
└── android/                            (0x10_000000000000, QTDIR)
    ├── storage/                        (0x11_<blake3_56>, QTLEASED | BulkPage)
    │   └── <grant_alias>/...           User-granted SAF folders (Downloads, DCIM, Documents); 4KB page-aligned reads
    ├── camera/                         (0x12_0000, QTDIR)
    │   ├── ctl                         (0x12_0001, QTVOLATILE | Control)   "lens back|front", "res 1920x1080", "torch on"
    │   ├── back.jpg                    (0x12_0002, QTVOLATILE | BulkPage)  Single-shot rear JPEG latched on Topen()
    │   ├── front.jpg                   (0x12_0003, QTVOLATILE | BulkPage)  Single-shot front JPEG latched on Topen()
    │   ├── qr                          (0x12_0004, QTVOLATILE | Metadata)  Reads decoded QR text string via rqrr!
    │   └── stream.mjpeg                (0x12_0005, QTVOLATILE | BulkPage)  Continuous Tstream / Rstream frame feed
    ├── sensors                         (0x13_0001, QTVOLATILE | Metadata)  ASCII key=val or 32B EXT_OBINARY SensorSnapshot
    ├── power                           (0x13_0002, QTVOLATILE | Metadata)  Battery %, mA current, thermal state
    ├── notify                          (0x14_0001, QTVOLATILE | Control)   Write "Title\tBody\n" -> Android notification
    └── intent                          (0x14_0002, QTVOLATILE | Control)   Write URL / path -> Android ShareSheet / Browser
```

> **Bonus Unix/Plan 9 Synergy (`/mnt/term/android/camera/qr`):** Exposing the live `rqrr` QR scanner as `/mnt/term/android/camera/qr` means any remote `rc` script or `domctl` session running on `cpu01` can also read a barcode or QR code through your phone's camera simply by running `qr_text = `{cat /n/android/camera/qr}`!

### 6.3 Core `Term9pServer` Dispatch & `Tcompound` Support (`r9term-vfs/src/lib.rs`)

```rust
// crates/r9term-vfs/src/lib.rs
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use tokio::sync::{Mutex, Notify};
use tokio::task::AbortHandle;

use crate::devs::PlatformHost;
use r9term_proto::mux::{MeshLane, OutboundReply};

pub const QTDIR: u8      = 0x80;
pub const QTFILE: u8     = 0x00;
// EXT_QID_VOLATILITY (0x0004) classes from `.planning/rfc-9p2000-aead.md`
pub const QTIMMUTABLE: u8 = 0x20;
pub const QTLEASED: u8    = 0x40;
pub const QTVOLATILE: u8  = 0x80;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Qid {
    pub qtype: u8,
    pub vers: u32,
    pub path: u64,
}

impl Qid {
    pub const fn dev_tag(&self) -> u8 {
        (self.path >> 56) as u8
    }
    pub const fn sub_id(&self) -> u64 {
        self.path & 0x00FF_FFFF_FFFF_FFFF
    }
}

pub enum OpenAttachment {
    None,
    /// Immutable byte buffer latched at `Topen` so multi-chunk `Tread` calls see consistent data.
    LatchedBytes(Arc<[u8]>),
    /// Detached native Android `ParcelFileDescriptor` for zero-JVM-copy `pread`/`pwrite`.
    SafFile { fd: Arc<OwnedFd>, writable: bool },
    /// Clone-allocated `/dev/draw/<n>` client context ID.
    DrawClient(u32),
}

pub struct FidEntry {
    pub qid: Qid,
    pub volatility: u8,
    pub rel_path: String,
    pub open_mode: Option<u8>,
    pub ext_obinary: bool,
    pub attachment: OpenAttachment,
}

pub struct Term9pServer<H: PlatformHost> {
    host: Arc<H>,
    fids: Mutex<HashMap<u32, FidEntry>>,
    inflight_tags: Mutex<HashMap<u16, AbortHandle>>,
    mouse_notify: Arc<Notify>,
    cons_notify: Arc<Notify>,
    msize: u32,
}

impl<H: PlatformHost> Term9pServer<H> {
    /// Selects `MeshLane` and 4 KB page-alignment flag (`FrameFlags::PAGE_ALIGNED`) per QID.
    #[inline]
    pub fn response_lane_for(qid: Qid, payload_len: usize) -> (MeshLane, bool) {
        match (qid.dev_tag(), qid.sub_id()) {
            // Control plane: consctl, audioctl, camera/ctl, notify, intent
            (0x01, 0x0002) | (0x02, 0x0002) | (0x12, 0x0001) | (0x14, _) => {
                (MeshLane::Control, false)
            }
            // Bulk streaming plane: /dev/draw/<n>/data, /dev/audio, /android/camera/*.jpg
            (0x03, id) if (id & 0xF000) == 0x2000 => (MeshLane::BulkPage, false),
            (0x02, 0x0001) | (0x12, 0x0002..=0x0003) | (0x12, 0x0005) => {
                (MeshLane::BulkPage, false)
            }
            // SAF files: 4 KB reads assert PAGE_ALIGNED so remote `ds/aead_pager` can lazy-fault!
            (0x11, _) if (qid.qtype & QTDIR) == 0 => {
                (MeshLane::BulkPage, payload_len == 4096)
            }
            // Interactive Metadata plane: /dev/mouse, /dev/cons, /dev/snarf, /android/camera/qr
            _ => (MeshLane::Metadata, false),
        }
    }

    /// Cancels blocked `/dev/mouse` or `/dev/cons` reads cleanly when remote process sends `Tflush` (108).
    pub async fn handle_tflush(&self, tag: u16, oldtag: u16) -> OutboundReply {
        if let Some(handle) = self.inflight_tags.lock().await.remove(&oldtag) {
            handle.abort();
        }
        OutboundReply::empty_rflush(tag, MeshLane::Control)
    }

    /// Evaluates `Topen`, latching dynamic snapshots (clipboard, camera JPEG, QR scan) or SAF FDs.
    pub async fn handle_topen(
        &self,
        fid: u32,
        mode: u8,
        ext_obinary: bool,
    ) -> Result<(Qid, u8, u32), &'static str> {
        let mut fids = self.fids.lock().await;
        let entry = fids.get_mut(&fid).ok_or("unknown fid")?;
        if entry.open_mode.is_some() {
            return Err("fid already open");
        }

        entry.ext_obinary = ext_obinary;
        entry.attachment = match (entry.qid.dev_tag(), entry.qid.sub_id()) {
            // `/dev/snarf` read
            (0x01, 0x0005) if (mode & 0x03) == 0 => {
                let text = self.host.get_clipboard()?;
                OpenAttachment::LatchedBytes(Arc::from(text.into_bytes()))
            }
            // `/android/camera/back.jpg` & `front.jpg`
            (0x12, 0x0002) => {
                let jpeg = self.host.capture_jpeg("back")?;
                OpenAttachment::LatchedBytes(Arc::from(jpeg))
            }
            (0x12, 0x0003) => {
                let jpeg = self.host.capture_jpeg("front")?;
                OpenAttachment::LatchedBytes(Arc::from(jpeg))
            }
            // `/android/camera/qr`: triggers camera QR scan and returns UTF-8 payload + newline
            (0x12, 0x0004) => {
                let mut qr = self.host.scan_qr_once()?;
                qr.push('\n');
                OpenAttachment::LatchedBytes(Arc::from(qr.into_bytes()))
            }
            // `/android/storage/...`: detach native FD from Android SAF ContentResolver
            (0x11, _) if (entry.qid.qtype & QTDIR) == 0 => {
                let fd = self.host.open_saf_fd(&entry.rel_path, mode, false)?;
                let writable = (mode & 0x03) != 0;
                OpenAttachment::SafFile { fd: Arc::new(fd), writable }
            }
            _ => OpenAttachment::None,
        };

        entry.open_mode = Some(mode);
        let iounit = self.msize.saturating_sub(28); // 28-byte AeadHeader envelope overhead
        Ok((entry.qid, entry.volatility, iounit))
    }
}
```

---

## 7. `UNSAFE-AUDIT.md` Boundary Accounting

All crates in `tools/r9term/` enforce `#![forbid(unsafe_code)]` except `r9term-android-ffi`, whose four FFI boundaries follow `r9`'s audit contract:

| File & Function | FFI Target | Invariant & Safety Proof |
| :--- | :--- | :--- |
| `jni_api.rs::nativeScanCameraLumaQr` | `GetDirectBufferAddress` (`PlaneProxy[0]`) | Direct `ByteBuffer` memory belongs to Android `ImageProxy` pinned on the caller thread until `nativeScanCameraLumaQr` returns; bounds checked against `row_stride * (height - 1) + width`. |
| `jni_api.rs::nativeOnSurfaceChanged` | `ANativeWindow_fromSurface` | Valid `Surface` local ref supplied by `SurfaceHolder.Callback2`; `NativeWindow` increments NDK refcount and releases via `ANativeWindow_release` on `Drop`. |
| `saf_fd.rs::open_detached_saf_fd` | `OwnedFd::from_raw_fd` | Kotlin invokes `ParcelFileDescriptor.detachFd()`, relinquishing JVM finalizer ownership so Rust `OwnedFd::drop` closes the descriptor exactly once. |
| `aaudio_io.rs::AAudioStream_dataCallback` | NDK `AAudio` PCM buffer slice | Audio buffer pointer and `num_frames * channels * 2` byte length are guaranteed valid by Android `AAudio` for the duration of the real-time callback; reads/writes only lock-free `ds` SPSC ringbuffer atomics. |

---

## 8. End-to-End Verification & Host Test Gates

1. **`r9term_qr_enroll_vectors` (Host Cargo Gate — No Android Emulator Required):**
   * Encodes synthetic Mode A (`QR_KIND_TICKET`) and Mode B (`QR_KIND_OFFLINE_BUNDLE`) `R9QR1` payloads into grayscale QR bitmaps in memory, runs `decode_luma_plane_r9qr` (`rqrr`) with non-trivial `row_stride` padding, verifies 6-digit SAS derivation, validates Ed25519 `MeshCert` chains (`CertFlags::NODE | CertFlags::USER` and group-mask attenuation `(leaf.groups_mask & !authority.groups_mask) == 0`), and confirms `build_ticket_claim_body` Keyed BLAKE3 MACs.
2. **`r9term_loopback_mount` (QEMU `x86_64` & `aarch64` Symmetric Gate):**
   * Runs headless `r9term-vfs` + `r9term-proto` on the host against an `r9` QEMU compute node (`cpu01`) over virtio-net port `564`.
   * Completes 1-RTT `Noise_IKpsk2` using a QR-provisioned `MeshCert`, mounts `/mnt/term` inside `cpu01`, verifies `Tcompound` (`Walk("android/notify") -> Open -> Write -> Clunk`) in 1 RTT, confirms `Tflush` cancels blocked `/dev/mouse` reads cleanly, and verifies 4 KB `FrameFlags::PAGE_ALIGNED` reads from `/mnt/term/android/storage/*` into `ds/src/aead_pager.rs`.
3. **End-to-End Mobile Workflow Smoke Test:**
   ```rc
   # 1. On da01 (or company web portal): mint a 5-minute QR enrollment ticket
   domctl invite --domain lab.r9 --user larry-phone --groups dev,pair_ab --ttl 300s --qr-draw

   # 2. Scan QR in r9term -> verify 6-digit SAS -> auto-mounts cpu01 & opens rio/acme

   # 3. Inside remote acme / rc on cpu01: pull a photo straight off the phone's storage
   cp /n/android/storage/DCIM/Camera/whiteboard.jpg /usr/larry/notes/

   # 4. Run full cluster gates remotely and buzz the phone on completion
   xtask gate-all && printf 'r9 build\tAll gates green!\n' > /n/android/notify
   ```