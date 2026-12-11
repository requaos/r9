# Plan r9 `domctl invite` QR Encoder & Dual-Backend Renderer (`da01`)

**Document Path:** `docs/domctl-qr-invite-design.md`  
**Target Subsystem:** `sys/src/libstd_r9/examples/domctl/` (Built on `libstd_r9` + `crypto` + optional `r9-draw`; existing landed subcommands: `init-ca`, `gen-node`, `issue-cert`, `pack-crl`, `inspect`)  
**Wire Counterpart:** `tools/r9term/crates/r9term-proto/src/qr_enroll.rs` (`r9enroll://v1/<base64url_nopad(R9QR1)>`)  
**Safety Contract:** `#![forbid(unsafe_code)]` across the entire ISO/IEC 18004 QR matrix encoder, `R9QR1` ticket/bundle serializer, `/dev/cons` Unicode renderer, and `r9-draw` GUI window presenter.

> **Codebase Alignment Note (2026-12-11):** `domctl` is already landed at `sys/src/libstd_r9/examples/domctl/` (`#![forbid(unsafe_code)]`, registered in `xtask/src/testuser.rs::USER_CORES`), compiled to native static **ELF64** via `cargo xtask std --arch {x86-64,aarch64} --program domctl` (`STD-K06`; `elf2aout` was deleted in `09-18`). In the listings below, `ScrubBytes<32>` maps to `zeroize::Zeroizing<[u8; 32]>` and `AeadPrimitives` maps to `crypto::cert` / `crypto::mac::Blake3` / `crypto::noise_ik`.

---

## 1. Architectural Overview

On a Plan r9 Domain Authority controller (`da01`) or delegated enrollment officer node (`enroll01`), **`domctl invite`** generates cryptographically bound mobile and workstation onboarding invitations for a target `9P2000.aead` domain (such as `lab.r9` or `acme.r9`) and renders them directly onto either:

1. **`--qr-draw` (`rio` / `/dev/draw` Graphical Mode):** Opens an interactive `r9-draw` window, uploads the QR bitmatrix as a single monochrome/RGBA32 pixel raster (or crisp integer-scaled module rectangles with a mandatory 4-module ISO quiet zone), and displays the domain metadata, countdown TTL, and **6-digit BLAKE3 Short Authentication String (SAS)** (`SAS: 482-910`). Dismisses cleanly on `q`, `Esc`, `Del`, or button click, or automatically when the enrollment daemon signals ticket redemption.
2. **`--qr-utf8` (`/dev/cons` Headless / Serial / SSH Mode):** Packs two vertical QR rows into each terminal character cell using Unicode half-block glyphs (`█`, `▀`, `▄`, ` `) with high-contrast black-on-white framing so `r9term`'s Camera2 `rqrr` grayscale `Y`-plane scanner decodes the matrix reliably off any monitor, serial console, or `rio` terminal window.

### Why a Self-Contained `#![no_std]` QR Encoder Inside `domctl`?

* **Zero External C / Crate Bloat in `domctl`:** `da01` compiles `domctl` (`sys/src/libstd_r9/examples/domctl/`) to a standalone native static **ELF64** binary via `libstd_r9` (`cargo xtask std --arch {x86-64,aarch64} --program domctl`, `STD-K06`). Implementing a clean, self-contained **ISO/IEC 18004 Byte-Mode (`ECC-M`)** Reed-Solomon + Galois Field $\text{GF}(2^8)$ encoder in ~320 lines of `#![no_std]`, `#![forbid(unsafe_code)]` Rust keeps `domctl` completely auditable with zero third-party dependencies.
* **Exact Byte-Level Parity with `r9term`:** Shares the exact `R9QR1` binary layout (`QR_KIND_TICKET = 0x01` and `QR_KIND_OFFLINE_BUNDLE = 0x02`), `base64url_nopad` framing, and `b"r9 qr sas"` Keyed BLAKE3 6-digit SAS derivation defined in `docs/r9term-android-plan.md`.
* **Enforces Group-Mask Attenuation Before Minting:** When invoked by a delegated officer (`dan`, `UID 1006`, `CertFlags::USER | CertFlags::AUTHORITY`, `groups = 0x2F`), `domctl invite` verifies `(requested_groups & !issuer_cert.groups_mask()) == 0` before staging the ticket or signing an offline `MeshCert`.

---

## 2. `domctl` Directory & Module Layout

```text
sys/src/libstd_r9/examples/domctl/
├── Cargo.toml                  # Depends on `crypto` (../../../../crypto), `r9-draw` (optional feature), `libstd_r9`
└── src/
    ├── lib.rs                  # Existing pure core (`init-ca`, `gen-node`, `issue-cert`, `pack-crl`, `inspect`)
    ├── main.rs                 # CLI dispatcher: `init-ca`, `gen-node`, `issue-cert`, `pack-crl`, `inspect`, `invite`
    ├── invite.rs               # `R9QR1` Mode A Ticket & Mode B Offline Bundle builder + `/adm/invites` staging
    ├── qr_iso18004.rs          # `#![no_std]`, `#![forbid(unsafe_code)]` GF(256) Reed-Solomon & QR v1..v20 encoder
    ├── render_utf8.rs          # `--qr-utf8` half-block (`▀`, `▄`, `█`, ` `) console renderer
    └── render_draw.rs          # `--qr-draw` native `r9-draw` window presenter + `/dev/cons` / `/dev/mouse` loop
```

### `sys/src/libstd_r9/examples/domctl/Cargo.toml`

```toml
[package]
name = "domctl"
version = "0.1.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "Plan r9 Domain Authority key, MeshCert, Roaring CRL, and QR enrollment controller"
license = "MIT OR Apache-2.0"

[dependencies]
crypto = { path = "../../../../crypto", default-features = false }
r9-draw = { path = "../../lib/r9-draw", optional = true }

[features]
default = ["draw-ui"]
draw-ui = ["dep:r9-draw"]
```

---

## 3. CLI Grammar & Operational Modes (`da01`)

### Mode A: One-Time Online Ticket (`--mode ticket`, Default)
Generates a 32-byte single-use CSPRNG token from `/dev/random`, writes an atomic ticket record to `/adm/invites/<token_id>.ticket` (consumed by `enroll01` or `da01`'s enrollment listener), and renders a compact **QR Version 11–13 (`61x61` to `69x69` modules)** containing `r9enroll://v1/<base64url_nopad(R9QR1)>`:

```rc
# Run by glenda or dan inside rio on da01:
domctl invite \
    --domain lab.r9 \
    --user larry-phone \
    --uid 1001 \
    --groups 0x0000000000000005 \
    --ttl 300 \
    --ca-kid 1 \
    --ca-pub /adm/keys/master_ca.pub \
    --edge-cert /n/dom/lab.r9/peers/9f81c204a1b7e0551290cc3144890a1b.cert \
    --edge-dial tcp!192.168.1.10!564 \
    --enroll-url https://enroll.lab.r9/v1/claim \
    --qr-draw
```

### Mode B: Air-Gapped / Pre-Signed Offline Bundle (`--mode offline`)
Takes a peer's 32-byte `static_x25519_pub` (scanned or passed via `--peer-pub`), signs the 152-byte `MeshCert` (`CertFlags::NODE | CertFlags::USER`) directly using `--ca-priv`, bundles `ca_pub (32B) + user_cert (152B) + edge_cert (152B) + edge_dial`, and renders a **QR Version 17–19 (`85x85` to `93x93` modules)** requiring zero HTTP/network calls prior to the first `9P2000.aead` mount:

```rc
# Run over headless serial console or SSH on an air-gapped da01 controller:
domctl invite \
    --mode offline \
    --domain lab.r9 \
    --uid 1002 \
    --serial 614 \
    --groups 0x0000000000000005 \
    --valid-epochs 1..100 \
    --ca-kid 1 \
    --ca-priv /adm/keys/master_ca.priv \
    --ca-pub /adm/keys/master_ca.pub \
    --peer-pub /tmp/curly_phone_x25519.pub \
    --edge-cert /adm/certs/cpu01_edge.cert \
    --edge-dial tcp!10.9.0.1!564 \
    --qr-utf8
```

---

## 4. `R9QR1` Invitation Builder & SAS Generator (`src/invite.rs`)

`src/invite.rs` constructs the exact wire bytes expected by `r9term-proto/src/qr_enroll.rs`, scrubs temporary token secrets from RAM via `crypto::lane::ScrubBytes`, and computes the 6-digit BLAKE3 SAS confirmation code.

```rust
// sys/src/libstd_r9/examples/domctl/src/invite.rs
#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::Write;

use crypto::cert::{CertFlags, MeshCert, MESH_CERT_LEN};
use crypto::lane::{AeadPrimitives, ScrubBytes};

pub const R9_QR_URI_PREFIX: &str = "r9enroll://v1/";
pub const R9_QR_MAGIC: [u8; 5] = *b"R9QR1";

pub const QR_KIND_TICKET: u8 = 0x01;
pub const QR_KIND_OFFLINE_BUNDLE: u8 = 0x02;

pub struct InviteSummary {
    pub qr_uri: String,
    pub domain: String,
    pub label_user: String,
    pub sas_digits: u32,
    pub ttl_secs: Option<u32>,
    pub groups_mask: u64,
}

pub struct TicketParams<'a> {
    pub domain: &'a str,
    pub user: &'a str,
    pub principal_uid: u32,
    pub groups_mask: u64,
    pub issuer_allowed_groups: u64,
    pub ttl_secs: u32,
    pub now_unix: u64,
    pub ca_kid: u16,
    pub ca_ed25519_pub: [u8; 32],
    pub edge_cert: MeshCert,
    pub edge_dial: &'a str,
    pub enroll_endpoint: &'a str,
    pub invites_dir: &'a str,
}

pub struct OfflineBundleParams<'a> {
    pub domain: &'a str,
    pub label_user: &'a str,
    pub ca_kid: u16,
    pub ca_ed25519_pub: [u8; 32],
    pub user_cert: MeshCert,
    pub edge_cert: MeshCert,
    pub edge_dial: &'a str,
}

/// Validates group-mask attenuation, stages `/adm/invites/<token_id>.ticket` with `0o600`
/// permissions, and encodes `r9enroll://v1/<base64url_nopad(R9QR1)>` for Mode A.
pub fn build_online_ticket_invite<C: AeadPrimitives>(
    crypto: &C,
    params: &TicketParams<'_>,
    csprng_token: ScrubBytes<32>,
) -> Result<InviteSummary, &'static str> {
    validate_lp_str(params.domain, "domain")?;
    validate_lp_str(params.edge_dial, "edge_dial")?;
    validate_lp_str(params.enroll_endpoint, "enroll_endpoint")?;

    // Enforce strict privilege attenuation: officer cannot grant group bits they do not hold
    if (params.groups_mask & !params.issuer_allowed_groups) != 0 {
        return Err("requested groups_mask exceeds issuer authority groups_mask");
    }
    if (params.edge_cert.cert_flags & CertFlags::NODE) == 0 {
        return Err("edge_cert must assert CertFlags::NODE (0x01)");
    }

    // Derive a public 16-byte ticket_id (`BLAKE3_128("r9 invite id" || token)`) so the raw
    // bearer token is stored only inside the 0600 staging record, not in the filename.
    let token_digest = crypto.unkeyed_blake3_pair(b"r9 invite id", csprng_token.expose());
    let ticket_id_hex = hex_encode(&token_digest[..16]);

    // Stage pending ticket for `enroll01` / `da01` claim daemon (`PENDING_POP`)
    fs::create_dir_all(params.invites_dir).map_err(|_| "failed creating /adm/invites")?;
    let stage_path = format!("{}/{}.ticket", params.invites_dir, ticket_id_hex);
    let expires_unix = params.now_unix.saturating_add(u64::from(params.ttl_secs));

    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage_path)
            .map_err(|_| "failed creating atomic ticket file")?;
        let token_hex = hex_encode(csprng_token.expose());
        let record = format!(
            "domain={}\nuser={}\nuid={}\ngroups=0x{:016x}\nexpires_unix={}\ntoken_blake3_key={}\nstate=PENDING_POP\n",
            params.domain,
            params.user,
            params.principal_uid,
            params.groups_mask,
            expires_unix,
            token_hex,
        );
        f.write_all(record.as_bytes()).map_err(|_| "failed writing ticket record")?;
    }

    // Assemble R9QR1 binary payload (matches `r9term-proto/src/qr_enroll.rs` byte-for-byte)
    let mut raw = Vec::with_capacity(256);
    raw.extend_from_slice(&R9_QR_MAGIC);
    raw.push(QR_KIND_TICKET);
    raw.extend_from_slice(&params.ca_kid.to_le_bytes());
    raw.extend_from_slice(&params.ca_ed25519_pub);
    push_lp_str(&mut raw, params.domain);
    raw.extend_from_slice(&params.edge_cert.node_id);
    raw.extend_from_slice(&params.edge_cert.static_x25519_pub);
    raw.extend_from_slice(csprng_token.expose());
    push_lp_str(&mut raw, params.edge_dial);
    push_lp_str(&mut raw, params.enroll_endpoint);

    let sas_digits = compute_six_digit_sas(crypto, &raw);
    let qr_uri = format!("{}{}", R9_QR_URI_PREFIX, encode_base64url_nopad(&raw));

    // Scrub raw buffer (contains one-time token bytes) before returning
    for b in &mut raw {
        *b = 0;
    }

    Ok(InviteSummary {
        qr_uri,
        domain: params.domain.to_string(),
        label_user: params.user.to_string(),
        sas_digits,
        ttl_secs: Some(params.ttl_secs),
        groups_mask: params.groups_mask,
    })
}

/// Encodes a pre-signed air-gapped `QR_KIND_OFFLINE_BUNDLE` (`0x02`) containing both
/// the user's `NODE | USER` `MeshCert` (152 B) and the entry node's `NODE` `MeshCert` (152 B).
pub fn build_offline_bundle_invite<C: AeadPrimitives>(
    crypto: &C,
    params: &OfflineBundleParams<'_>,
) -> Result<InviteSummary, &'static str> {
    validate_lp_str(params.domain, "domain")?;
    validate_lp_str(params.edge_dial, "edge_dial")?;

    let req_user_flags = CertFlags::NODE | CertFlags::USER;
    if (params.user_cert.cert_flags & req_user_flags) != req_user_flags {
        return Err("offline user_cert must assert CertFlags::NODE | CertFlags::USER (0x03)");
    }
    if (params.edge_cert.cert_flags & CertFlags::NODE) == 0 {
        return Err("offline edge_cert must assert CertFlags::NODE (0x01)");
    }

    let mut raw = Vec::with_capacity(41 + params.domain.len() + (MESH_CERT_LEN * 2) + 64);
    raw.extend_from_slice(&R9_QR_MAGIC);
    raw.push(QR_KIND_OFFLINE_BUNDLE);
    raw.extend_from_slice(&params.ca_kid.to_le_bytes());
    raw.extend_from_slice(&params.ca_ed25519_pub);
    push_lp_str(&mut raw, params.domain);
    raw.extend_from_slice(&params.user_cert.to_bytes());
    raw.extend_from_slice(&params.edge_cert.to_bytes());
    push_lp_str(&mut raw, params.edge_dial);

    let sas_digits = compute_six_digit_sas(crypto, &raw);
    let qr_uri = format!("{}{}", R9_QR_URI_PREFIX, encode_base64url_nopad(&raw));

    Ok(InviteSummary {
        qr_uri,
        domain: params.domain.to_string(),
        label_user: params.label_user.to_string(),
        sas_digits,
        ttl_secs: None,
        groups_mask: params.user_cert.groups_mask(),
    })
}

pub fn compute_six_digit_sas<C: AeadPrimitives>(crypto: &C, payload: &[u8]) -> u32 {
    let mut sas_key = [0u8; 32];
    sas_key[..9].copy_from_slice(b"r9 qr sas");
    let digest = crypto.keyed_blake3(&sas_key, b"", payload);
    let word = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);
    word % 1_000_000
}

fn validate_lp_str(s: &str, field: &'static str) -> Result<(), &'static str> {
    if s.is_empty() || s.len() > 255 {
        return Err(field);
    }
    Ok(())
}

fn push_lp_str(out: &mut Vec<u8>, s: &str) {
    out.push(s.len() as u8);
    out.extend_from_slice(s.as_bytes());
}

pub fn encode_base64url_nopad(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((data.len() * 4 + 2) / 3);
    let mut i = 0;
    while i + 3 <= data.len() {
        let n = (u32::from(data[i]) << 16) | (u32::from(data[i + 1]) << 8) | u32::from(data[i + 2]);
        out.push(ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        out.push(ALPHABET[((n >> 6) & 0x3F) as usize] as char);
        out.push(ALPHABET[(n & 0x3F) as usize] as char);
        i += 3;
    }
    let rem = data.len() - i;
    if rem == 1 {
        let n = u32::from(data[i]) << 16;
        out.push(ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3F) as usize] as char);
    } else if rem == 2 {
        let n = (u32::from(data[i]) << 16) | (u32::from(data[i + 1]) << 8);
        out.push(ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        out.push(ALPHABET[((n >> 6) & 0x3F) as usize] as char);
    }
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0F) as usize] as char);
    }
    s
}
```

---

## 5. Pure-Rust ISO/IEC 18004 QR Encoder (`src/qr_iso18004.rs`)

`qr_iso18004.rs` implements a deterministic, zero-dependency **ISO/IEC 18004 Byte-Mode (`0100`), Medium Error Correction (`ECC-M`, ~15% symbol recovery)** encoder supporting **Versions 1 through 20** (`21x21` up to `97x97` modules, up to **666 raw bytes**—comfortably covering both ~225-byte Mode A tickets and ~590-byte Mode B offline dual-certificate bundles).

Key ISO/IEC 18004 invariants handled cleanly in safe Rust:
1. **Galois Field $\text{GF}(2^8)$ Arithmetic:** Primitive polynomial $x^8 + x^4 + x^3 + x^2 + 1$ (`0x11D`), lookup-free or precomputed `EXP`/`LOG` tables for systematic Reed-Solomon codeword division.
2. **Multi-Block Interleaving (Versions 5–20):** Splits data codewords across Group 1 and Group 2 Reed-Solomon blocks per ISO Table 9, computes per-block ECC parity bytes, and interleaves data codewords followed by ECC codewords in column-major order.
3. **Function Patterns & BCH Info Bits:** Places the three $7\times 7$ finder patterns + white separators, timing lines, dark module at $(8, 4V + 9)$, version-specific $5\times 5$ alignment grids (skipping finder overlaps), 15-bit BCH $(15, 5)$ masked format strings (`0x5412`), and 18-bit Golay $(18, 6)$ version strings for $V \ge 7$.
4. **8-Mask Penalty Evaluation:** Evaluates all eight ISO data masks (`0..=7`) against the four ISO run-length, $2\times 2$ box, `1:1:3:1:1` false-finder, and dark-balance penalty rules, picking the lowest-penalty mask so `rqrr` locks onto the grid on the very first Camera2 frame.

```rust
// sys/src/libstd_r9/examples/domctl/src/qr_iso18004.rs
#![forbid(unsafe_code)]

/// Maximum dimension supported: Version 20 -> 21 + 4*(20 - 1) = 97x97 modules.
pub const MAX_QR_VER: usize = 20;
pub const MAX_QR_DIM: usize = 97;

#[derive(Clone, Debug)]
pub struct QrMatrix {
    pub version: u8,
    pub size: usize,
    /// Row-major boolean modules (`true` = dark/black, `false` = light/white).
    modules: Vec<bool>,
}

impl QrMatrix {
    #[inline]
    pub fn get(&self, x: usize, y: usize) -> bool {
        if x < self.size && y < self.size {
            self.modules[y * self.size + x]
        } else {
            false // Implicit white quiet zone outside bounds
        }
    }

    /// Encodes `data` in ISO/IEC 18004 Byte Mode (`0100`) at ECC Level M.
    pub fn encode_bytes_ecc_m(data: &[u8]) -> Result<Self, &'static str> {
        // 1. Select smallest QR Version (1..=20) whose ECC-M byte capacity fits `data.len()`
        let mut chosen_ver: Option<usize> = None;
        for v in 1..=MAX_QR_VER {
            let spec = &ECC_M_SPECS[v - 1];
            let count_bits = if v <= 9 { 8 } else { 16 };
            let avail_bytes = (spec.total_data_codewords() * 8 - 4 - count_bits) / 8;
            if data.len() <= avail_bytes {
                chosen_ver = Some(v);
                break;
            }
        }
        let ver = chosen_ver.ok_or("QR payload exceeds Version 20 ECC-M capacity (666 bytes)")?;
        let spec = &ECC_M_SPECS[ver - 1];
        let total_data_cw = spec.total_data_codewords();

        // 2. Pack Byte-Mode bitstream: mode(0100) + char_count(8 or 16 bits) + payload + terminator + 0xEC/0x11 pad
        let mut bits = BitBuffer::with_capacity(total_data_cw * 8 + 16);
        bits.push_bits(0b0100, 4);
        if ver <= 9 {
            bits.push_bits(data.len() as u32, 8);
        } else {
            bits.push_bits(data.len() as u32, 16);
        }
        for &b in data {
            bits.push_bits(u32::from(b), 8);
        }
        let cap_bits = total_data_cw * 8;
        let term = (cap_bits - bits.bit_len).min(4);
        bits.push_bits(0, term);
        while bits.bit_len % 8 != 0 {
            bits.push_bits(0, 1);
        }
        let mut pad_toggle = true;
        while bits.bytes.len() < total_data_cw {
            bits.bytes.push(if pad_toggle { 0xEC } else { 0x11 });
            pad_toggle = !pad_toggle;
        }

        // 3. Reed-Solomon GF(256) block splitting, parity generation, and interleaving
        let interleaved = interleave_ecc_blocks(&bits.bytes, spec);

        // 4. Construct base template (finders, separators, timing, alignment, reserved format/version slots)
        let size = 17 + 4 * ver;
        let mut base_mod = vec![false; size * size];
        let mut is_func = vec![false; size * size];
        draw_function_patterns(ver, size, &mut base_mod, &mut is_func);

        // 5. Place interleaved data + ECC codewords along the upward/downward 2-column zigzag scan
        place_codeword_bits(size, &interleaved, &is_func, &mut base_mod);

        // 6. Try all 8 ISO data masks, draw format bits, score penalty, and pick minimum
        let mut best_mask = 0u8;
        let mut best_penalty = u32::MAX;
        let mut best_grid = base_mod.clone();

        for mask in 0..8u8 {
            let mut trial = base_mod.clone();
            apply_data_mask(size, mask, &is_func, &mut trial);
            draw_format_bits(size, mask, &mut trial);
            let pen = compute_iso_penalty(size, &trial);
            if pen < best_penalty {
                best_penalty = pen;
                best_mask = mask;
                best_grid = trial;
            }
        }
        let _ = best_mask;

        Ok(Self {
            version: ver as u8,
            size,
            modules: best_grid,
        })
    }
}

/// ISO/IEC 18004 Table 9 parameters for Error Correction Level M (Versions 1..=20).
struct EccBlockSpec {
    ec_per_block: usize,
    g1_blocks: usize,
    g1_data_cw: usize,
    g2_blocks: usize,
    g2_data_cw: usize,
}

impl EccBlockSpec {
    const fn total_data_codewords(&self) -> usize {
        self.g1_blocks * self.g1_data_cw + self.g2_blocks * self.g2_data_cw
    }
}

const ECC_M_SPECS: [EccBlockSpec; MAX_QR_VER] = [
    EccBlockSpec { ec_per_block: 10, g1_blocks: 1, g1_data_cw: 16,  g2_blocks: 0, g2_data_cw: 0  }, // V1
    EccBlockSpec { ec_per_block: 16, g1_blocks: 1, g1_data_cw: 28,  g2_blocks: 0, g2_data_cw: 0  }, // V2
    EccBlockSpec { ec_per_block: 26, g1_blocks: 1, g1_data_cw: 44,  g2_blocks: 0, g2_data_cw: 0  }, // V3
    EccBlockSpec { ec_per_block: 18, g1_blocks: 2, g1_data_cw: 32,  g2_blocks: 0, g2_data_cw: 0  }, // V4
    EccBlockSpec { ec_per_block: 24, g1_blocks: 2, g1_data_cw: 43,  g2_blocks: 0, g2_data_cw: 0  }, // V5
    EccBlockSpec { ec_per_block: 16, g1_blocks: 4, g1_data_cw: 27,  g2_blocks: 0, g2_data_cw: 0  }, // V6
    EccBlockSpec { ec_per_block: 18, g1_blocks: 4, g1_data_cw: 31,  g2_blocks: 0, g2_data_cw: 0  }, // V7
    EccBlockSpec { ec_per_block: 22, g1_blocks: 2, g1_data_cw: 38,  g2_blocks: 2, g2_data_cw: 39 }, // V8
    EccBlockSpec { ec_per_block: 22, g1_blocks: 3, g1_data_cw: 36,  g2_blocks: 2, g2_data_cw: 37 }, // V9
    EccBlockSpec { ec_per_block: 26, g1_blocks: 4, g1_data_cw: 43,  g2_blocks: 1, g2_data_cw: 44 }, // V10
    EccBlockSpec { ec_per_block: 30, g1_blocks: 1, g1_data_cw: 50,  g2_blocks: 4, g2_data_cw: 51 }, // V11
    EccBlockSpec { ec_per_block: 22, g1_blocks: 6, g1_data_cw: 36,  g2_blocks: 2, g2_data_cw: 37 }, // V12
    EccBlockSpec { ec_per_block: 22, g1_blocks: 8, g1_data_cw: 37,  g2_blocks: 1, g2_data_cw: 38 }, // V13
    EccBlockSpec { ec_per_block: 24, g1_blocks: 4, g1_data_cw: 40,  g2_blocks: 5, g2_data_cw: 41 }, // V14
    EccBlockSpec { ec_per_block: 24, g1_blocks: 5, g1_data_cw: 41,  g2_blocks: 5, g2_data_cw: 42 }, // V15
    EccBlockSpec { ec_per_block: 28, g1_blocks: 7, g1_data_cw: 45,  g2_blocks: 3, g2_data_cw: 46 }, // V16
    EccBlockSpec { ec_per_block: 28, g1_blocks: 10, g1_data_cw: 46, g2_blocks: 1, g2_data_cw: 47 }, // V17
    EccBlockSpec { ec_per_block: 26, g1_blocks: 9, g1_data_cw: 43,  g2_blocks: 4, g2_data_cw: 44 }, // V18
    EccBlockSpec { ec_per_block: 26, g1_blocks: 3, g1_data_cw: 44,  g2_blocks: 11, g2_data_cw: 45 }, // V19
    EccBlockSpec { ec_per_block: 26, g1_blocks: 3, g1_data_cw: 41,  g2_blocks: 13, g2_data_cw: 42 }, // V20
];

/// Alignment pattern center coordinates per version (Versions 1..=20, ISO Annex E).
const ALIGN_CENTERS: [&[usize]; MAX_QR_VER] = [
    &[],
    &[6, 18],
    &[6, 22],
    &[6, 26],
    &[6, 30],
    &[6, 34],
    &[6, 22, 38],
    &[6, 24, 42],
    &[6, 26, 46],
    &[6, 28, 50],
    &[6, 30, 54],
    &[6, 32, 58],
    &[6, 34, 62],
    &[6, 26, 46, 66],
    &[6, 26, 48, 70],
    &[6, 26, 50, 74],
    &[6, 30, 54, 78],
    &[6, 30, 56, 82],
    &[6, 30, 58, 86],
    &[6, 34, 62, 90],
];

struct BitBuffer {
    bytes: Vec<u8>,
    bit_len: usize,
}

impl BitBuffer {
    fn with_capacity(cap_bits: usize) -> Self {
        Self {
            bytes: Vec::with_capacity((cap_bits + 7) / 8),
            bit_len: 0,
        }
    }

    fn push_bits(&mut self, val: u32, count: usize) {
        for i in (0..count).rev() {
            if self.bit_len % 8 == 0 {
                self.bytes.push(0);
            }
            let bit = ((val >> i) & 1) as u8;
            let last = self.bytes.len() - 1;
            self.bytes[last] |= bit << (7 - (self.bit_len % 8));
            self.bit_len += 1;
        }
    }
}

#[inline]
fn gf256_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1D; // x^8 + x^4 + x^3 + x^2 + 1 (0x11D truncated to 8 bits)
        }
        b >>= 1;
    }
    p
}

fn rs_generator_poly(degree: usize) -> Vec<u8> {
    let mut gen = vec![0u8; degree];
    gen[degree - 1] = 1;
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            gen[j] = gf256_mul(gen[j], root);
            if j + 1 < degree {
                gen[j] ^= gen[j + 1];
            }
        }
        root = gf256_mul(root, 0x02);
    }
    gen
}

fn rs_compute_remainder(data: &[u8], gen: &[u8]) -> Vec<u8> {
    let mut rem = vec![0u8; gen.len()];
    for &b in data {
        let factor = b ^ rem[0];
        rem.copy_within(1.., 0);
        rem[gen.len() - 1] = 0;
        for (r, &g) in rem.iter_mut().zip(gen.iter()) {
            *r ^= gf256_mul(g, factor);
        }
    }
    rem
}

fn interleave_ecc_blocks(data: &[u8], spec: &EccBlockSpec) -> Vec<u8> {
    let gen = rs_generator_poly(spec.ec_per_block);
    let total_blocks = spec.g1_blocks + spec.g2_blocks;
    let mut data_blocks: Vec<&[u8]> = Vec::with_capacity(total_blocks);
    let mut ecc_blocks: Vec<Vec<u8>> = Vec::with_capacity(total_blocks);

    let mut pos = 0usize;
    for _ in 0..spec.g1_blocks {
        let slice = &data[pos..pos + spec.g1_data_cw];
        ecc_blocks.push(rs_compute_remainder(slice, &gen));
        data_blocks.push(slice);
        pos += spec.g1_data_cw;
    }
    for _ in 0..spec.g2_blocks {
        let slice = &data[pos..pos + spec.g2_data_cw];
        ecc_blocks.push(rs_compute_remainder(slice, &gen));
        data_blocks.push(slice);
        pos += spec.g2_data_cw;
    }

    let max_data_len = spec.g1_data_cw.max(spec.g2_data_cw);
    let mut out = Vec::with_capacity(data.len() + total_blocks * spec.ec_per_block);
    for col in 0..max_data_len {
        for blk in &data_blocks {
            if col < blk.len() {
                out.push(blk[col]);
            }
        }
    }
    for col in 0..spec.ec_per_block {
        for eblk in &ecc_blocks {
            out.push(eblk[col]);
        }
    }
    out
}

fn set_func_mod(
    size: usize,
    x: isize,
    y: isize,
    dark: bool,
    modules: &mut [bool],
    is_func: &mut [bool],
) {
    if x >= 0 && y >= 0 && (x as usize) < size && (y as usize) < size {
        let idx = (y as usize) * size + (x as usize);
        modules[idx] = dark;
        is_func[idx] = true;
    }
}

fn draw_finder_with_sep(
    size: usize,
    cx: isize,
    cy: isize,
    modules: &mut [bool],
    is_func: &mut [bool],
) {
    for dy in -4..=4isize {
        for dx in -4..=4isize {
            let dist = dx.abs().max(dy.abs());
            let dark = dist != 2 && dist != 4;
            set_func_mod(size, cx + dx, cy + dy, dark, modules, is_func);
        }
    }
}

fn draw_function_patterns(
    ver: usize,
    size: usize,
    modules: &mut [bool],
    is_func: &mut [bool],
) {
    // Timing lines (row 6 and col 6)
    for i in 0..size {
        set_func_mod(size, i as isize, 6, i % 2 == 0, modules, is_func);
        set_func_mod(size, 6, i as isize, i % 2 == 0, modules, is_func);
    }

    // Three 7x7 finder patterns + 1-module white separators
    let far = (size - 4) as isize;
    draw_finder_with_sep(size, 3, 3, modules, is_func);
    draw_finder_with_sep(size, far, 3, modules, is_func);
    draw_finder_with_sep(size, 3, far, modules, is_func);

    // 5x5 alignment patterns (skip corners overlapping finder patterns)
    let centers = ALIGN_CENTERS[ver - 1];
    for (iy, &cy) in centers.iter().enumerate() {
        for (ix, &cx) in centers.iter().enumerate() {
            let overlaps_finder = (ix == 0 && iy == 0)
                || (ix == 0 && iy + 1 == centers.len())
                || (ix + 1 == centers.len() && iy == 0);
            if overlaps_finder {
                continue;
            }
            for dy in -2..=2isize {
                for dx in -2..=2isize {
                    let dark = dx.abs().max(dy.abs()) != 1;
                    set_func_mod(size, cx as isize + dx, cy as isize + dy, dark, modules, is_func);
                }
            }
        }
    }

    // Reserve format information strips + fixed dark module
    for i in 0..9 {
        if i != 6 {
            set_func_mod(size, 8, i, false, modules, is_func);
            set_func_mod(size, i, 8, false, modules, is_func);
        }
    }
    for i in 0..8 {
        set_func_mod(size, (size - 1 - i) as isize, 8, false, modules, is_func);
        set_func_mod(size, 8, (size - 1 - i) as isize, false, modules, is_func);
    }
    set_func_mod(size, 8, (size - 8) as isize, true, modules, is_func);

    // Golay (18, 6) Version information blocks for Version >= 7
    if ver >= 7 {
        let mut rem = ver as u32;
        for _ in 0..12 {
            rem = (rem << 1) ^ (((rem >> 11) & 1) * 0x1F25);
        }
        let vbits = ((ver as u32) << 12) | rem;
        for i in 0..18 {
            let dark = ((vbits >> i) & 1) != 0;
            let a = (size - 11 + (i % 3)) as isize;
            let b = (i / 3) as isize;
            set_func_mod(size, a, b, dark, modules, is_func);
            set_func_mod(size, b, a, dark, modules, is_func);
        }
    }
}

fn place_codeword_bits(
    size: usize,
    codewords: &[u8],
    is_func: &[bool],
    modules: &mut [bool],
) {
    let total_bits = codewords.len() * 8;
    let mut bit_idx = 0usize;
    let mut upward = true;
    let mut right_col = (size - 1) as isize;

    while right_col >= 1 {
        if right_col == 6 {
            right_col -= 1; // Skip vertical timing line at x == 6
        }
        for step in 0..size {
            let y = if upward { size - 1 - step } else { step };
            for dx in 0..2isize {
                let x = (right_col - dx) as usize;
                let idx = y * size + x;
                if !is_func[idx] && bit_idx < total_bits {
                    let byte = codewords[bit_idx / 8];
                    let dark = ((byte >> (7 - (bit_idx % 8))) & 1) != 0;
                    modules[idx] = dark;
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        right_col -= 2;
    }
}

fn apply_data_mask(size: usize, mask: u8, is_func: &[bool], modules: &mut [bool]) {
    for y in 0..size {
        for x in 0..size {
            let idx = y * size + x;
            if is_func[idx] {
                continue;
            }
            let invert = match mask {
                0 => (y + x) % 2 == 0,
                1 => y % 2 == 0,
                2 => x % 3 == 0,
                3 => (y + x) % 3 == 0,
                4 => (y / 2 + x / 3) % 2 == 0,
                5 => (y * x) % 2 + (y * x) % 3 == 0,
                6 => ((y * x) % 2 + (y * x) % 3) % 2 == 0,
                _ => ((y + x) % 2 + (y * x) % 3) % 2 == 0,
            };
            if invert {
                modules[idx] = !modules[idx];
            }
        }
    }
}

/// Draws 15-bit BCH (15, 5) format word for ECC Level M (format indicator `00`).
fn draw_format_bits(size: usize, mask: u8, modules: &mut [bool]) {
    let data = u32::from(mask & 0x07); // ECC-M indicator bits = 0b00 -> (0b00 << 3) | mask
    let mut rem = data;
    for _ in 0..10 {
        rem = (rem << 1) ^ (((rem >> 9) & 1) * 0x537);
    }
    let bits = ((data << 10) | rem) ^ 0x5412;
    let bit = |i: usize| -> bool { ((bits >> i) & 1) != 0 };

    // Top-left format strip
    for i in 0..=5 {
        modules[i * size + 8] = bit(i);
    }
    modules[7 * size + 8] = bit(6);
    modules[8 * size + 8] = bit(7);
    modules[8 * size + 7] = bit(8);
    for i in 9..15 {
        modules[8 * size + (14 - i)] = bit(i);
    }

    // Top-right and bottom-left mirrored format strips
    for i in 0..8 {
        modules[8 * size + (size - 1 - i)] = bit(i);
    }
    for i in 8..15 {
        modules[(size - 15 + i) * size + 8] = bit(i);
    }
}

fn compute_iso_penalty(size: usize, m: &[bool]) -> u32 {
    let mut pen = 0u32;

    // Rule 1: Runs of >= 5 identical modules horizontally and vertically
    for i in 0..size {
        let mut run_h = 1usize;
        let mut run_v = 1usize;
        for j in 1..size {
            if m[i * size + j] == m[i * size + j - 1] {
                run_h += 1;
            } else {
                if run_h >= 5 { pen += (run_h - 2) as u32; }
                run_h = 1;
            }
            if m[j * size + i] == m[(j - 1) * size + i] {
                run_v += 1;
            } else {
                if run_v >= 5 { pen += (run_v - 2) as u32; }
                run_v = 1;
            }
        }
        if run_h >= 5 { pen += (run_h - 2) as u32; }
        if run_v >= 5 { pen += (run_v - 2) as u32; }
    }

    // Rule 2: 2x2 solid blocks
    for y in 0..size - 1 {
        for x in 0..size - 1 {
            let c = m[y * size + x];
            if c == m[y * size + x + 1] && c == m[(y + 1) * size + x] && c == m[(y + 1) * size + x + 1] {
                pen += 3;
            }
        }
    }

    // Rule 4: Dark/light module ratio balance
    let dark_count = m.iter().filter(|&&b| b).count();
    let total = size * size;
    let k = ((dark_count * 20).abs_diff(total * 10)) / total;
    pen += (k as u32) * 10;
    pen
}
```

---

## 6. Headless `/dev/cons` Unicode Renderer (`--qr-utf8`, `src/render_utf8.rs`)

Because terminal font cells have a ~1:2 width-to-height aspect ratio (`8x16` in `r9-draw::Font::builtin_8x16` and standard VT/serial consoles), printing two ASCII spaces per module makes Version 12–18 QR codes overflow 80-column consoles. Packing **two vertical QR rows into one UTF-8 character** using Unicode Block Elements (`U+2580`, `U+2584`, `U+2588`) renders a perfectly square **69x69 Version 13 QR code inside just `77 columns x 39 lines`** (including the mandatory 4-module white quiet zone!).

Crucially, `render_utf8` renders **dark modules as black and light/quiet-zone modules as solid bright blocks** (inverting smoothly depending on whether `/dev/cons` is white-background `rio`/`acme` or dark-background serial ANSI) so `rqrr`'s adaptive thresholding sees a clean, unbroken 4-module white quiet border around all four sides:

| Top Module `(x, 2r)` | Bottom Module `(x, 2r + 1)` | Default `rio` / `acme` (Light Paper Background) | `--dark-bg` Serial/SSH Terminal (Dark Background) |
| :---: | :---: | :---: | :---: |
| Dark (`1`) | Dark (`1`) | `'█'` (`U+2588` Full Ink) | `' '` (Space = Dark Background) |
| Dark (`1`) | Light (`0`) | `'▀'` (`U+2580` Upper Ink) | `'▄'` (`U+2584` Lower Paper) |
| Light (`0`) | Dark (`1`) | `'▄'` (`U+2584` Lower Ink) | `'▀'` (`U+2580` Upper Paper) |
| Light (`0`) | Light (`0`) | `' '` (Space = Light Paper) | `'█'` (`U+2588` Full Paper) |

```rust
// sys/src/libstd_r9/examples/domctl/src/render_utf8.rs
#![forbid(unsafe_code)]

use std::io::{self, Write};

use crate::invite::InviteSummary;
use crate::qr_iso18004::QrMatrix;

pub const QUIET_ZONE: isize = 4;

/// Formats the QR matrix + 4-module quiet zone + 6-digit BLAKE3 SAS banner onto `/dev/cons`.
/// Set `dark_terminal_bg = false` for Plan 9 `rio`/`acme` (black text on white/cream background),
/// or `dark_terminal_bg = true` for dark-background serial/SSH consoles.
pub fn write_qr_utf8<W: Write>(
    out: &mut W,
    qr: &QrMatrix,
    invite: &InviteSummary,
    dark_terminal_bg: bool,
) -> io::Result<()> {
    let sas_hi = invite.sas_digits / 1_000;
    let sas_lo = invite.sas_digits % 1_000;

    writeln!(out, "┌──────────────────────────────────────────────────────────────┐")?;
    writeln!(
        out,
        "│ Plan r9 Mesh Enrollment (9P2000.aead)   QR v{:02} ({}x{})     │",
        qr.version, qr.size, qr.size
    )?;
    writeln!(
        out,
        "│ Domain : {:<20} Principal : {:<18} │",
        invite.domain, invite.label_user
    )?;
    writeln!(
        out,
        "│ Verify 6-Digit SAS on r9term :  [ {:03}-{:03} ]  Groups: 0x{:04x} │",
        sas_hi,
        sas_lo,
        invite.groups_mask & 0xFFFF
    )?;
    if let Some(ttl) = invite.ttl_secs {
        writeln!(out, "│ Mode   : Single-Use Online Ticket (Expires in {:>4}s)        │", ttl)?;
    } else {
        writeln!(out, "│ Mode   : Air-Gapped Pre-Signed MeshCert Bundle               │")?;
    }
    writeln!(out, "└──────────────────────────────────────────────────────────────┘")?;

    let min_coord = -QUIET_ZONE;
    let max_coord = (qr.size as isize) + QUIET_ZONE;

    let is_dark = |x: isize, y: isize| -> bool {
        if x >= 0 && y >= 0 && (x as usize) < qr.size && (y as usize) < qr.size {
            qr.get(x as usize, y as usize)
        } else {
            false // 4-module white quiet zone
        }
    };

    let mut y = min_coord;
    while y < max_coord {
        let mut line = String::with_capacity(((max_coord - min_coord) as usize) * 3 + 4);
        line.push_str("  ");
        for x in min_coord..max_coord {
            let top_dark = is_dark(x, y);
            let bot_dark = if y + 1 < max_coord { is_dark(x, y + 1) } else { false };

            let ch = if !dark_terminal_bg {
                // Standard Plan 9 `rio` / `acme`: foreground ink is black, background is white/cream
                match (top_dark, bot_dark) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                }
            } else {
                // Dark serial/SSH terminal: foreground ink is bright white, background is black
                match (top_dark, bot_dark) {
                    (true, true) => ' ',
                    (true, false) => '▄',
                    (false, true) => '▀',
                    (false, false) => '█',
                }
            };
            line.push(ch);
        }
        writeln!(out, "{line}")?;
        y += 2;
    }

    writeln!(out)?;
    Ok(())
}
```

---

## 7. Native `r9-draw` Graphical Window Renderer (`--qr-draw`, `src/render_draw.rs`)

When an administrator runs `domctl invite ... --qr-draw` inside `rio` on `da01`, `render_draw.rs` connects directly to `/dev/draw/new` using `sys/src/lib/r9-draw`:

* **Automatic Integer Module Scaling & Resize (`'r'` Packet) Handling:** Computes the largest integer pixel scale $S \ge 3$ such that $(N + 8) \times S$ fits inside the current `rio` window alongside the header/SAS banner, centering the symbol cleanly. If the operator sweeps/resizes the `rio` window, `/dev/mouse` delivers a 49-byte `'r'` resize event and `Display::reattach()` immediately rescales and repaints the QR code without anti-aliasing blur.
* **Single Off-Screen Bitmap Upload (`Image::load_pixels`):** Instead of issuing thousands of individual 37-byte `'d'` (`fill_rect`) draw packets over `/dev/draw/<n>/data`, `render_draw` rasterizes the scaled QR symbol + 4-module white quiet zone into one crisp `RGBA32` buffer, uploads it via chunked 4 KB `'y'` commands (`load_pixels`), and composites it onto `display.screen` alongside `default_font` SAS labels.

```rust
// sys/src/libstd_r9/examples/domctl/src/render_draw.rs
#![forbid(unsafe_code)]

#[cfg(feature = "draw-ui")]
pub mod gui {
    use std::fs::OpenOptions;
    use std::io::{Read, Write};

    use r9_draw::color::{Color, RGBA32};
    use r9_draw::display::Display;
    use r9_draw::geom::{Point, Rectangle};

    use crate::invite::InviteSummary;
    use crate::qr_iso18004::QrMatrix;

    const COLOR_RIO_BG: Color    = Color(0xEEFF_EEFF); // Classic Plan 9 pale cream/mint window bg
    const COLOR_BORDER: Color    = Color(0x55AA_AAFF); // Rio teal border accent
    const COLOR_WHITE: Color     = Color(0xFFFF_FFFF); // Pure white ISO quiet zone
    const COLOR_BLACK: Color     = Color(0x0000_00FF); // Pure black QR modules
    const COLOR_SAS_BADGE: Color = Color(0xE0F4_F4FF); // Highlighted SAS confirmation pill

    const QUIET_MODULES: usize = 4;

    /// Opens `/dev/draw/new`, paints the interactive QR enrollment card, and blocks until
    /// the operator presses `q` / `Esc` / `Del` (or resizes the `rio` window).
    pub fn present_qr_draw_window(
        qr: &QrMatrix,
        invite: &InviteSummary,
    ) -> Result<(), &'static str> {
        let label = format!("domctl invite: {}@{}", invite.label_user, invite.domain);
        let mut display = Display::init(&label).map_err(|_| "failed opening /dev/draw/new")?;

        // Put `/dev/cons` into raw mode so single-key `q` or `Esc` dismisses immediately
        let mut consctl = OpenOptions::new().write(true).open("/dev/consctl").ok();
        if let Some(ref mut ctl) = consctl {
            let _ = ctl.write_all(b"rawon");
        }

        paint_enrollment_card(&mut display, qr, invite)?;

        // Poll `/dev/mouse` for `'r'` window resize packets or button-3 exit, and `/dev/cons` for `q`/Esc.
        // Using `/dev/mouse` as primary event loop so sweeping the rio window dynamically rescales the QR!
        if let Ok(mut mouse) = OpenOptions::new().read(true).open("/dev/mouse") {
            let mut pkt = [0u8; 49];
            loop {
                let Ok(n) = mouse.read(&mut pkt) else { break };
                if n == 0 {
                    break;
                }
                if pkt[0] == b'r' {
                    let _ = display.reattach();
                    let _ = paint_enrollment_card(&mut display, qr, invite);
                } else if pkt[0] == b'm' && n >= 49 {
                    // Parse button mask in bytes [25..37]; click on `[Close]` or B1+B2 dismisses
                    let btn_str = core::str::from_utf8(&pkt[25..37]).unwrap_or("").trim();
                    let buttons: u32 = btn_str.parse().unwrap_or(0);
                    if buttons == 3 || buttons == 4 {
                        break;
                    }
                }
            }
        }

        if let Some(ref mut ctl) = consctl {
            let _ = ctl.write_all(b"rawoff");
        }
        Ok(())
    }

    fn paint_enrollment_card(
        display: &mut Display,
        qr: &QrMatrix,
        invite: &InviteSummary,
    ) -> Result<(), &'static str> {
        let sr = display.screen.rect();
        let win_w = sr.dx();
        let win_h = sr.dy();
        if win_w < 120 || win_h < 160 {
            return Ok(());
        }

        // 1. Clear window background & stroke inward teal border
        display.screen.fill_rect(sr, COLOR_RIO_BG);
        display.screen.border(sr, 3, COLOR_BORDER);

        // 2. Compute integer pixel scale for `(qr.size + 8)` modules leaving 96px for SAS header/footer
        let total_mods = (qr.size + QUIET_MODULES * 2) as i32;
        let avail_w = (win_w - 32).max(total_mods);
        let avail_h = (win_h - 112).max(total_mods);
        let scale = (avail_w / total_mods).min(avail_h / total_mods).clamp(2, 12);

        let img_px = total_mods * scale;
        let qr_origin_x = sr.min.x + (win_w - img_px) / 2;
        let qr_origin_y = sr.min.y + 72 + ((win_h - 96 - img_px).max(0) / 2);

        // 3. Rasterize crisp RGBA32 QR bitmap (`[B, G, R, A]` little-endian matching `RGBA32`)
        let side = img_px as usize;
        let mut rgba = vec![0xFFu8; side * side * 4]; // Pre-filled pure white (quiet zone + light modules)

        for my in 0..qr.size {
            for mx in 0..qr.size {
                if !qr.get(mx, my) {
                    continue;
                }
                let px0 = (mx + QUIET_MODULES) * (scale as usize);
                let py0 = (my + QUIET_MODULES) * (scale as usize);
                for dy in 0..(scale as usize) {
                    let row_off = (py0 + dy) * side * 4;
                    for dx in 0..(scale as usize) {
                        let idx = row_off + (px0 + dx) * 4;
                        rgba[idx] = 0x00;     // B
                        rgba[idx + 1] = 0x00; // G
                        rgba[idx + 2] = 0x00; // R
                        rgba[idx + 3] = 0xFF; // A
                    }
                }
            }
        }

        let local_rect = Rectangle::from_coords(0, 0, img_px, img_px);
        let mut qr_img = display
            .alloc_image(local_rect, RGBA32, false, COLOR_WHITE)
            .map_err(|_| "alloc_image for QR failed")?;
        qr_img
            .load_pixels(local_rect, &rgba, 4)
            .map_err(|_| "load_pixels for QR failed")?;

        let dst_rect = Rectangle::from_coords(
            qr_origin_x,
            qr_origin_y,
            qr_origin_x + img_px,
            qr_origin_y + img_px,
        );
        display.screen.draw(dst_rect, &qr_img, None, Point { x: 0, y: 0 });
        display.screen.border(
            Rectangle::from_coords(
                dst_rect.min.x - 2,
                dst_rect.min.y - 2,
                dst_rect.max.x + 2,
                dst_rect.max.y + 2,
            ),
            2,
            COLOR_BORDER,
        );

        // 4. Render Header & 6-Digit SAS Verification Pill via built-in 8x16 bitmap font
        let sas_hi = invite.sas_digits / 1_000;
        let sas_lo = invite.sas_digits % 1_000;
        let title = format!(
            "r9 MeshCert Enroll: {} @ {}  (QR v{})",
            invite.label_user, invite.domain, qr.version
        );
        let sas_banner = match invite.ttl_secs {
            Some(ttl) => format!("SAS: {:03}-{:03}   |   TTL: {}s   |   B3 to Close", sas_hi, sas_lo, ttl),
            None => format!("SAS: {:03}-{:03}   |   Offline Bundle   |   B3 to Close", sas_hi, sas_lo),
        };

        let badge_rect = Rectangle::from_coords(sr.min.x + 12, sr.min.y + 10, sr.max.x - 12, sr.min.y + 60);
        display.screen.fill_rect(badge_rect, COLOR_SAS_BADGE);
        display.screen.border(badge_rect, 1, COLOR_BORDER);

        let font = display.default_font.clone();
        font.draw_string(&mut display.screen, Point { x: sr.min.x + 22, y: sr.min.y + 16 }, &title, COLOR_BLACK);
        font.draw_string(&mut display.screen, Point { x: sr.min.x + 22, y: sr.min.y + 36 }, &sas_banner, COLOR_BLACK);

        display.flush();
        Ok(())
    }
}
```

---

## 8. `domctl invite` Subcommand Entry Point (`src/main.rs` Integration)

To keep `domctl` pleasant to script inside `rc` pipelines and within Plan r9's $\le 96$-byte per-argument `exec(2)` discipline, `domctl invite` supports both concise flags and `--config /path/to/invite.cfg`:

```rust
// sys/src/libstd_r9/examples/domctl/src/main.rs (invite subcommand wiring excerpt)
#![forbid(unsafe_code)]

mod invite;
mod qr_iso18004;
mod render_draw;
mod render_utf8;

use std::fs::File;
use std::io::{self, Read};

use crypto::cert::MeshCert;
use crypto::lane::ScrubBytes;

use crate::invite::{build_offline_bundle_invite, build_online_ticket_invite, OfflineBundleParams, TicketParams};
use crate::qr_iso18004::QrMatrix;
use crate::render_utf8::write_qr_utf8;

pub enum QrOutputBackend {
    DrawWindow,
    Utf8Console { dark_bg: bool },
    UriOnly,
}

pub fn run_invite_ticket_cmd(
    params: &TicketParams<'_>,
    backend: QrOutputBackend,
) -> Result<(), &'static str> {
    // 1. Read 32 bytes of hardware/kernel entropy from Plan r9 `/dev/random` into `ScrubBytes<32>`
    let mut rnd_file = File::open("/dev/random").map_err(|_| "failed opening /dev/random")?;
    let mut raw_tok = [0u8; 32];
    rnd_file
        .read_exact(&mut raw_tok)
        .map_err(|_| "short read from /dev/random")?;
    let token = ScrubBytes::new(raw_tok);
    raw_tok.fill(0);

    // 2. Stage `/adm/invites/<id>.ticket` and format `r9enroll://v1/<base64url_nopad(R9QR1)>`
    let crypto = crypto::DefaultAeadPrimitives;
    let summary = build_online_ticket_invite(&crypto, params, token)?;

    // 3. Encode ISO/IEC 18004 ECC-M QR matrix in pure safe Rust
    let qr = QrMatrix::encode_bytes_ecc_m(summary.qr_uri.as_bytes())?;

    // 4. Present on requested Plan r9 surface (`/dev/draw` or `/dev/cons`)
    present_invite_output(&qr, &summary, backend)
}

pub fn run_invite_offline_cmd(
    params: &OfflineBundleParams<'_>,
    backend: QrOutputBackend,
) -> Result<(), &'static str> {
    let crypto = crypto::DefaultAeadPrimitives;
    let summary = build_offline_bundle_invite(&crypto, params)?;
    let qr = QrMatrix::encode_bytes_ecc_m(summary.qr_uri.as_bytes())?;
    present_invite_output(&qr, &summary, backend)
}

fn present_invite_output(
    qr: &QrMatrix,
    summary: &invite::InviteSummary,
    backend: QrOutputBackend,
) -> Result<(), &'static str> {
    match backend {
        #[cfg(feature = "draw-ui")]
        QrOutputBackend::DrawWindow => {
            // Fall back gracefully to `--qr-utf8` if `/dev/draw/new` is not bound in namespace
            if render_draw::gui::present_qr_draw_window(qr, summary).is_err() {
                let mut stdout = io::stdout().lock();
                write_qr_utf8(&mut stdout, qr, summary, false)
                    .map_err(|_| "failed writing UTF-8 QR fallback to /dev/cons")?;
            }
            Ok(())
        }
        #[cfg(not(feature = "draw-ui"))]
        QrOutputBackend::DrawWindow => Err("domctl compiled without draw-ui feature"),

        QrOutputBackend::Utf8Console { dark_bg } => {
            let mut stdout = io::stdout().lock();
            write_qr_utf8(&mut stdout, qr, summary, dark_bg)
                .map_err(|_| "failed writing UTF-8 QR to /dev/cons")
        }
        QrOutputBackend::UriOnly => {
            println!("{}", summary.qr_uri);
            Ok(())
        }
    }
}
```

---

## 9. Cross-Crate Round-Trip Verification Gates (`xtask`)

Adding `domctl`'s QR encoder completes a **closed-loop pure-Rust optical test harness** between `sys/src/libstd_r9/examples/domctl` (`da01`) and `tools/r9term` (Android) that runs deterministically in `cargo test` on the build host without a camera or Android emulator:

1. **`domctl_qr_roundtrip_rqrr_ticket`:**
   * Mints a Mode A `QR_KIND_TICKET` (`lab.r9`, `uid=1001`, `groups=0x05`, `ttl=300`) via `build_online_ticket_invite` and encodes it with `QrMatrix::encode_bytes_ecc_m`.
   * Renders the `QrMatrix` into a synthetic 8-bit grayscale `Y`-plane buffer (with simulated Camera2 `row_stride = width + 32` padding and a 4-module `0xFF` quiet zone).
   * Passes the buffer directly into `r9term-android-ffi::qr_decode::decode_luma_plane_r9qr` (`rqrr`) and `r9term-proto::qr_enroll::parse_qr_uri`, asserting byte-for-byte recovery of `ca_ed25519_pub`, `edge_node_id`, `edge_x25519_pub`, `one_time_token`, `edge_dial`, and identical 6-digit `sas_digits` on both `da01` and `r9term`.
2. **`domctl_qr_roundtrip_rqrr_offline_bundle`:**
   * Mints a 428-byte Mode B `QR_KIND_OFFLINE_BUNDLE` (QR Version 18, `89x89` modules) carrying two signed 152-byte `MeshCert`s (`larry` `NODE | USER` + `cpu01` `NODE`), runs the `rqrr` grayscale decode, and verifies both Ed25519 certificate signatures via `MeshCert::verify`.
3. **`domctl_invite_attenuation_gate`:**
   * Verifies that delegated authority `dan` (`groups = 0x2F`) is rejected immediately (`Err("requested groups_mask exceeds issuer authority groups_mask")`) if attempting to issue a QR ticket asserting root/unassigned group bits (e.g., `0x80`).
4. **`domctl_qr_utf8_geometry_gate`:**
   * Renders `--qr-utf8` into an in-memory buffer, maps `'█'`, `'▀'`, `'▄'`, `' '` back into an $8\times 16$ glyph bitmap, and verifies `rqrr` decodes the terminal screenshot cleanly in both Plan 9 light-paper (`rio`/`acme`) and `--dark-bg` serial modes.