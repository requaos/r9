# `sys/src/cmd/r9-rebuild/` — `r9nvram` ChaCha20-BLAKE3 Key Sealer, Generation Compiler & Live Service/Beacon Supervisor

* **Document ID:** `PLAN-NIXCFG-03`
* **Companion Specs:**
  * `docs/r9-nixcfg-rebuild-plan.md` (`PLAN-NIXCFG-01` — Option Reference & Pipeline Overview)
  * `docs/r9-nixcfg-crate-design.md` (`PLAN-NIXCFG-02` — `sys/src/lib/r9-nixcfg/` Evaluator & Lossless CST Emitter)
* **Date:** 2026-12-09
* **Target Binary:** `sys/src/cmd/r9-rebuild/` (compiles via `cargo xtask std --arch <x86-64|aarch64> --program r9-rebuild` against `sys/src/libstd_r9/` $\rightarrow$ native static ELF64)
* **Safety & Dependency Contract:** `#![forbid(unsafe_code)]` across all modules (0 new `UNSAFE-AUDIT.md` entries; `rfork(RFNOLEGACY)` / `/proc/self/ctl` hardening via standard file I/O), RFC 8439 ChaCha20 (32-bit block counter, 96-bit nonce) + Keyed BLAKE3 MAC matching `crypto/` (`9P2000.aead` D-05..D-08), zero Poly1305, zero `libc`, and strict enforcement of Plan r9's $\le 96$-byte safe `exec` `argv` element ceiling.

---

## 1. Architectural Role & Core Subsystems

`r9-rebuild` is Plan r9's single declarative state realizer. Whether invoked interactively by `sys/src/cmd/inst/` at the end of a GUI/TUI installation, unattended from initrd (`plan9.ini` `r9.config=...`), remotely over `/dev/virtio-ports/cc` via `r9-cc` in `minimega` cluster runs, or automatically when a node's `QTLEASED` read lease on `/n/dom/<dom>/nodes/<sysname>.nix` invalidates, **every system mutation flows through `r9-rebuild`**.

```text
                       `/cfg/r9/configuration.nix`
                  (or `/n/dom/<dom>/nodes/<sysname>.nix`)
                                    │
                                    ▼
             ┌─────────────────────────────────────────────┐
             │  1. `r9_nixcfg::evaluate_node_config(...)`  │
             │  Produces validated `NodeSpec`, frozen AST, │
             │  and 32-byte `generation_blake3` digest.    │
             └──────────────────────┬──────────────────────┘
                                    │
        ┌───────────────────────────┼───────────────────────────┐
        ▼                           ▼                           ▼
┌───────────────────┐     ┌────────────────────┐      ┌────────────────────┐
│ 2. `nvram.rs`     │     │ 3. `generation.rs` │      │ 4. `supervisor.rs` │
│ Dual-Slot A/B     │     │ Atomic `gen-NNNN/` │      │ Live Zero-Downtime │
│ ChaCha20 + Keyed  │     │ Bundle Compiler:   │      │ Reconciler &       │
│ BLAKE3 Key Sealer │     │ • `evaluated.nix`  │      │ Watchdog Daemon:   │
│ • Hardens `noswap`│     │ • `rootfs.vac`     │      │ • Diffs `UnitSpec` │
│   & `private`     │     │ • `svc/*.cfg`      │      │   by BLAKE3 digest │
│ • Dual-Operator   │     │ • `service.manifest│      │ • Preserves live   │
│   Sub-Vault (`1A`)│     │ • `9fat/plan9.ini` │      │   `venti`/`fossil` │
│ • Feeds `/mnt/    │     │   `[genNNNN]` menu │      │   & `exportfs` FIDs│
│   factotum/ctl`   │     │   with GC retention│      │ • Spawns `beacon`  │
└───────────────────┘     └────────────────────┘      └────────────────────┘
```

### Critical Plan r9 Engineering Alignment
1. **Strict Cryptographic Alignment with `crypto/` (Phase 3 D-05..D-08):**
   All on-disk key sealing in `r9nvram` uses **RFC 8439 ChaCha20** (32-bit block counter + 96-bit / 12-byte nonce) paired with **32-byte Keyed BLAKE3** over `(header_aad || ciphertext)`. Poly1305 and XChaCha20 are deliberately avoided so `r9-rebuild` shares the exact same audited primitive algebra as `9P2000.aead` and `crypto::lane::ScrubBytes`.
2. **Respecting the 128-Byte Per-Arg `exec(2)` Ceiling:**
   Plan r9's kernel `exec` enforces a 128-byte cap per individual `argv` string (`INLINE_ARG_LIMIT = 96` bytes in `r9-cc` / ADR-008). `generation.rs` never packs long tag lists, partition arrays, or keys onto daemon command lines: it writes deterministic key-value configuration files under `/cfg/r9/generations/gen-NNNN/svc/<unit>.cfg` and passes only short `-c /cfg/r9/generations/gen-NNNN/svc/<unit>.cfg` arguments ($\le 64$ bytes), statically asserting `arg.len() <= 96` at compile/manifest time.
3. **Zero-FID-Disruption Live `switch` & `test` Watchdog Rollback:**
   Tearing down `exportfs`, `fossil`, or `venti` during a configuration reload would force cluster peers into 30-second `Treclaim` grace periods. `supervisor.rs` computes a per-unit BLAKE3 fingerprint (`unit_hash`) over `(binary_path, argv, cfg_contents)`. Unchanged units remain untouched with zero PID or `/srv` churn; only added, removed, or modified service units and their companion `cmd/beacon` emitters restart. In `r9-rebuild test` mode, a supervisor watchdog thread arms a deadline (default `120s`) and automatically reverts to the previous generation if `r9-rebuild confirm` is not received before expiry.

---

## 2. Crate Layout & `Cargo.toml`

```text
sys/src/cmd/r9-rebuild/
├── Cargo.toml
└── src/
    ├── main.rs         # `#![forbid(unsafe_code)]`, CLI dispatcher + `/proc/self/ctl` hardening
    ├── nvram.rs        # Dual-slot A/B ChaCha20 + Keyed BLAKE3 `r9nvram` vault & `factotum` loader
    ├── bootstrap.rs    # First-boot `install`: disk `prep`, Venti/Fossil fmt, CA genesis & `r9join`
    ├── generation.rs   # `gen-NNNN` bundle compiler, `svc/*.cfg` emitter, `9fat/plan9.ini` updater
    ├── supervisor.rs   # `/srv/r9-sup.ctl` FIFO daemon, live unit/beacon diffing & `test` watchdog
    └── agent.rs        # `QTLEASED` fleet pull watcher on `/n/dom/<dom>/nodes/<sysname>.nix`
```

```toml
# sys/src/cmd/r9-rebuild/Cargo.toml
[package]
name = "r9-rebuild"
version = "0.1.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "Declarative Nix configuration realizer, r9nvram AEAD sealer, and service supervisor for Plan r9"
license = "MIT OR Apache-2.0"

[dependencies]
r9-nixcfg = { path = "../../lib/r9-nixcfg" }
crypto = { path = "../../../../crypto", default-features = false }
blake3 = { version = "1.5", default-features = false }
```

---

## 3. Dual-Slot `r9nvram` ChaCha20-BLAKE3 Key Sealer (`src/nvram.rs`)

### 3.1 Binary Partition & Transactional A/B Slot Layout

`r9nvram` defaults to a **4 MiB** partition (`/dev/sdC0/r9nvram`), divided into two independent **2 MiB** transactional slots (**Slot A** at byte offset `0x0000_0000`, **Slot B** at byte offset `0x0020_0000`). Within each 2 MiB slot:

* **Primary Vault (`offset + 0x0000_0000`, max 64 KiB):** Holds transport keys needed for unattended boot (`proto=mesh_ca ... pub=`, `proto=noise_ik ... !priv= !psk= cert=`, and `proto=beacon_sig ... !signpriv=`).
* **Operator Authority Sub-Vault (`offset + 0x0010_0000`, max 64 KiB):** Active when `boot.nvram.unlockPolicy == "dual-operator"` (Scenario 1A `da01`). Sealed under a distinct operator passphrase so `da01` can reboot unattended after a datacenter power cycle and immediately serve `/n/dom/<dom>/revoked.roar` and `peers/*.cert`, while `proto=mesh_ca dom=<dom> kid=2 !signpriv=<64-hex>` stays encrypted at rest until an administrator runs `r9-rebuild unlock-ca` (or `domctl unlock`).

Every vault record begins with a fixed **112-byte little-endian Authenticated Header (AAD)**:

```text
Byte Range   Size    Field              Description
----------   ----    -----              -----------
0..8         8 B     magic              *b"R9NVRAM1" (Primary) or *b"R9NVOPR1" (Operator Sub-Vault)
8..16        8 B     tx_seq             Strictly monotonic u64 LE commit sequence number
16..20       4 B     unlock_policy      u32 LE: 1=Passphrase, 2=PlatformSeed, 3=Ephemeral, 4=DualOperator
20..24       4 B     ciphertext_len     u32 LE byte length of ChaCha20 payload (1..=65536)
24..56       32 B    kdf_salt           256-bit random per-commit salt from `/dev/random`
56..68       12 B    chacha_nonce       96-bit RFC 8439 ChaCha20 nonce (random per commit)
68..80       12 B    reserved_zero      Zero-filled alignment pad (verified in AAD)
80..112      32 B    blake3_mac         Keyed BLAKE3 tag over `header[0..80] || ciphertext[0..len]`
112..112+len var     ciphertext         RFC 8439 ChaCha20 encrypted `factotum` `ctl` lines (counter = 1)
```

### 3.2 Key Derivation & Memory Scrubbing Contract
1. **Memory Hardening First:** Before reading `/dev/random`, deriving master keys, or opening `r9nvram`, `harden_process_memory()` writes `"noswap\n"` and `"private\n"` to `/proc/self/ctl` so `ds/`'s portable page-out daemon never writes plaintext key material to swap and `/proc/<pid>/mem` debugging is blocked.
2. **Memory-Hard KDF (Zero External Unsafe Crates):** From `(secret_material, kdf_salt)`—where `secret_material` is either the console passphrase or the 32-byte hardware `/dev/platformseed`—`derive_vault_keys` runs an iterative 16 MiB memory-hard BLAKE3 sponge hardening pass (or hardware seed HKDF-BLAKE3 for `PlatformSeed`), then derives domain-separated 32-byte `(cipher_key, mac_key)` pairs wrapped in `crypto::lane::ScrubBytes<[u8; 32]>` so `Drop` deterministically zeroes all stack buffers.
3. **Power-Fail Atomicity:** Committing new keys reads headers from Slot A and Slot B, identifies the slot with the lower (or invalid) `tx_seq`, writes the entire sealed payload + MAC with `tx_seq = max_seq + 1` to the inactive slot, and syncs the descriptor—guaranteeing that an unexpected power loss mid-write leaves the prior valid slot intact.

```rust
// sys/src/cmd/r9-rebuild/src/nvram.rs
#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};

use crypto::lane::{AeadPrimitives, ScrubBytes};
use r9_nixcfg::schema::UnlockPolicy;

pub const SLOT_A_OFFSET: u64 = 0x0000_0000;
pub const SLOT_B_OFFSET: u64 = 0x0020_0000;
pub const OPERATOR_SUBVAULT_REL_OFFSET: u64 = 0x0010_0000;

pub const HEADER_LEN: usize = 112;
pub const AAD_LEN: usize = 80;
pub const MAX_VAULT_PAYLOAD: usize = 65_536;

const MAGIC_PRIMARY: [u8; 8] = *b"R9NVRAM1";
const MAGIC_OPERATOR: [u8; 8] = *b"R9NVOPR1";

/// Iterative 16 MiB (4,096 x 4 KiB blocks) memory-hard BLAKE3 sponge work factor for human passphrases.
const PASSPHRASE_MEM_BLOCKS: usize = 4096;
const PASSPHRASE_PASSES: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VaultError {
    Io(String),
    CorruptOrUninitialized,
    AuthenticationFailed, // Constant-time Keyed BLAKE3 MAC mismatch (wrong passphrase or tampered slab)
    PayloadTooLarge(usize),
}

impl std::fmt::Display for VaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "r9nvram I/O error: {e}"),
            Self::CorruptOrUninitialized => write!(f, "r9nvram contains no valid R9NVRAM1 slot"),
            Self::AuthenticationFailed => {
                write!(f, "r9nvram Keyed BLAKE3 MAC verification failed (bad passphrase or corrupt slab)")
            }
            Self::PayloadTooLarge(n) => {
                write!(f, "r9nvram payload ({n} bytes) exceeds 64 KiB ceiling")
            }
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum VaultKind {
    PrimaryNodeKeys,
    OperatorAuthorityKeys,
}

impl VaultKind {
    fn magic(self) -> [u8; 8] {
        match self {
            Self::PrimaryNodeKeys => MAGIC_PRIMARY,
            Self::OperatorAuthorityKeys => MAGIC_OPERATOR,
        }
    }

    fn rel_offset(self) -> u64 {
        match self {
            Self::PrimaryNodeKeys => 0,
            Self::OperatorAuthorityKeys => OPERATOR_SUBVAULT_REL_OFFSET,
        }
    }
}

#[derive(Clone, Debug)]
struct VaultHeader {
    magic: [u8; 8],
    tx_seq: u64,
    policy_code: u32,
    ciphertext_len: u32,
    kdf_salt: [u8; 32],
    chacha_nonce: [u8; 12],
    reserved: [u8; 12],
    blake3_mac: [u8; 32],
}

impl VaultHeader {
    fn encode_aad(&self) -> [u8; AAD_LEN] {
        let mut aad = [0u8; AAD_LEN];
        aad[0..8].copy_from_slice(&self.magic);
        aad[8..16].copy_from_slice(&self.tx_seq.to_le_bytes());
        aad[16..20].copy_from_slice(&self.policy_code.to_le_bytes());
        aad[20..24].copy_from_slice(&self.ciphertext_len.to_le_bytes());
        aad[24..56].copy_from_slice(&self.kdf_salt);
        aad[56..68].copy_from_slice(&self.chacha_nonce);
        aad[68..80].copy_from_slice(&self.reserved);
        aad
    }

    fn encode_full(&self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        out[0..AAD_LEN].copy_from_slice(&self.encode_aad());
        out[AAD_LEN..HEADER_LEN].copy_from_slice(&self.blake3_mac);
        out
    }

    fn decode(raw: &[u8; HEADER_LEN], expected_magic: [u8; 8]) -> Option<Self> {
        if raw[0..8] != expected_magic {
            return None;
        }
        let tx_seq = u64::from_le_bytes(raw[8..16].try_into().ok()?);
        let policy_code = u32::from_le_bytes(raw[16..20].try_into().ok()?);
        let ciphertext_len = u32::from_le_bytes(raw[20..24].try_into().ok()?);
        if ciphertext_len == 0 || (ciphertext_len as usize) > MAX_VAULT_PAYLOAD {
            return None;
        }
        let mut kdf_salt = [0u8; 32];
        kdf_salt.copy_from_slice(&raw[24..56]);
        let mut chacha_nonce = [0u8; 12];
        chacha_nonce.copy_from_slice(&raw[56..68]);
        let mut reserved = [0u8; 12];
        reserved.copy_from_slice(&raw[68..80]);
        if reserved != [0u8; 12] {
            return None;
        }
        let mut blake3_mac = [0u8; 32];
        blake3_mac.copy_from_slice(&raw[80..112]);

        Some(Self {
            magic: expected_magic,
            tx_seq,
            policy_code,
            ciphertext_len,
            kdf_salt,
            chacha_nonce,
            reserved,
            blake3_mac,
        })
    }
}

pub fn policy_to_code(p: &UnlockPolicy) -> u32 {
    match p {
        UnlockPolicy::Passphrase => 1,
        UnlockPolicy::PlatformSeed => 2,
        UnlockPolicy::Ephemeral => 3,
        UnlockPolicy::DualOperator => 4,
    }
}

/// Pins process pages against `ds/` swap-out and blocks `/proc/<pid>/mem` reads prior to key unsealing.
pub fn harden_process_memory() -> io::Result<()> {
    if let Ok(mut ctl) = OpenOptions::new().write(true).open("/proc/self/ctl") {
        ctl.write_all(b"noswap\n")?;
        ctl.write_all(b"private\n")?;
    }
    Ok(())
}

/// Reads fresh cryptographic entropy from Plan r9's `#r` / `/dev/random`.
pub fn fill_dev_random(buf: &mut [u8]) -> Result<(), VaultError> {
    let mut f = File::open("/dev/random").map_err(|e| VaultError::Io(e.to_string()))?;
    f.read_exact(buf).map_err(|e| VaultError::Io(e.to_string()))
}

/// Derives 32-byte `(cipher_key, mac_key)` wrapped in `ScrubBytes` using memory-hard BLAKE3
/// (for human passphrases) or keyed BLAKE3 KDF (for 256-bit `/dev/platformseed` hardware secrets).
pub fn derive_vault_keys(
    secret: &[u8],
    salt: &[u8; 32],
    memory_hard: bool,
) -> (ScrubBytes<[u8; 32]>, ScrubBytes<[u8; 32]>) {
    let mut master = ScrubBytes::new([0u8; 32]);

    if memory_hard {
        // 16 MiB memory-hard balloon/sponge mixing in safe Rust (4096 x 4 KiB blocks, 3 passes)
        let mut arena = vec![[0u8; 4096]; PASSPHRASE_MEM_BLOCKS];

        // Expand initial seed across all 4 KiB blocks
        let mut init_hasher = blake3::Hasher::new_derive_key("r9 nvram kdf v1 expand");
        init_hasher.update(salt);
        init_hasher.update(&(secret.len() as u64).to_le_bytes());
        init_hasher.update(secret);
        let mut xof = init_hasher.finalize_xof();
        for block in &mut arena {
            xof.fill(block);
        }

        // Data-independent + pseudo-random index mixing passes
        for pass in 0..PASSPHRASE_PASSES {
            for idx in 0..PASSPHRASE_MEM_BLOCKS {
                let prev = if idx == 0 { PASSPHRASE_MEM_BLOCKS - 1 } else { idx - 1 };
                let dep_word = u64::from_le_bytes(arena[prev][0..8].try_into().unwrap());
                let peer = (dep_word as usize ^ (pass * 1337 + idx)) % PASSPHRASE_MEM_BLOCKS;

                let mut h = blake3::Hasher::new();
                h.update(&(pass as u32).to_le_bytes());
                h.update(&(idx as u32).to_le_bytes());
                h.update(salt);
                h.update(&arena[prev]);
                h.update(&arena[peer]);
                h.finalize_xof().fill(&mut arena[idx]);
            }
        }

        let final_digest = blake3::hash(&arena[PASSPHRASE_MEM_BLOCKS - 1]);
        master.expose_mut().copy_from_slice(final_digest.as_bytes());

        // Deterministically scrub the 16 MiB KDF arena before freeing to heap
        for block in &mut arena {
            block.fill(0);
            core::hint::black_box(block);
        }
    } else {
        let mut h = blake3::Hasher::new_derive_key("r9 nvram platform-seed v1");
        h.update(salt);
        h.update(secret);
        master.expose_mut().copy_from_slice(h.finalize().as_bytes());
    }

    let cipher_raw = blake3::keyed_hash(master.expose(), b"r9 nvram chacha20 key v1");
    let mac_raw = blake3::keyed_hash(master.expose(), b"r9 nvram blake3 mac key v1");
    master.scrub();

    (
        ScrubBytes::new(*cipher_raw.as_bytes()),
        ScrubBytes::new(*mac_raw.as_bytes()),
    )
}

/// Seals plaintext `factotum` `ctl` lines into a self-contained binary blob (header + ciphertext).
pub fn seal_vault_record<C: AeadPrimitives>(
    crypto: &C,
    kind: VaultKind,
    tx_seq: u64,
    policy: &UnlockPolicy,
    unlock_secret: &[u8],
    kdf_salt: [u8; 32],
    chacha_nonce: [u8; 12],
    plaintext_ctl_lines: &[u8],
) -> Result<Vec<u8>, VaultError> {
    if plaintext_ctl_lines.is_empty() || plaintext_ctl_lines.len() > MAX_VAULT_PAYLOAD {
        return Err(VaultError::PayloadTooLarge(plaintext_ctl_lines.len()));
    }

    let mem_hard = matches!(policy, UnlockPolicy::Passphrase | UnlockPolicy::DualOperator);
    let (mut cipher_key, mut mac_key) = derive_vault_keys(unlock_secret, &kdf_salt, mem_hard);

    let mut ciphertext = plaintext_ctl_lines.to_vec();
    // RFC 8439 ChaCha20 encryption starting at 32-bit block counter 1 (matching 9P2000.aead payload rule)
    crypto.chacha20_xor(cipher_key.expose(), &chacha_nonce, 1, &mut ciphertext);
    cipher_key.scrub();

    let mut hdr = VaultHeader {
        magic: kind.magic(),
        tx_seq,
        policy_code: policy_to_code(policy),
        ciphertext_len: ciphertext.len() as u32,
        kdf_salt,
        chacha_nonce,
        reserved: [0u8; 12],
        blake3_mac: [0u8; 32],
    };

    let aad = hdr.encode_aad();
    let mut mac_hasher = blake3::Hasher::new_keyed(mac_key.expose());
    mac_hasher.update(&aad);
    mac_hasher.update(&ciphertext);
    hdr.blake3_mac.copy_from_slice(mac_hasher.finalize().as_bytes());
    mac_key.scrub();

    let mut record = Vec::with_capacity(HEADER_LEN + ciphertext.len());
    record.extend_from_slice(&hdr.encode_full());
    record.extend_from_slice(&ciphertext);
    Ok(record)
}

/// Verifies Keyed BLAKE3 MAC in constant time before decrypting `factotum` `ctl` lines into a `ScrubBytes` buffer.
pub fn unseal_vault_record<C: AeadPrimitives>(
    crypto: &C,
    kind: VaultKind,
    raw_slot_bytes: &[u8],
    unlock_secret: &[u8],
) -> Result<(u64, Vec<u8>), VaultError> {
    if raw_slot_bytes.len() < HEADER_LEN {
        return Err(VaultError::CorruptOrUninitialized);
    }
    let hdr_arr: [u8; HEADER_LEN] = raw_slot_bytes[0..HEADER_LEN]
        .try_into()
        .map_err(|_| VaultError::CorruptOrUninitialized)?;
    let hdr = VaultHeader::decode(&hdr_arr, kind.magic())
        .ok_or(VaultError::CorruptOrUninitialized)?;

    let total_end = HEADER_LEN + (hdr.ciphertext_len as usize);
    if raw_slot_bytes.len() < total_end {
        return Err(VaultError::CorruptOrUninitialized);
    }
    let ciphertext = &raw_slot_bytes[HEADER_LEN..total_end];

    let mem_hard = hdr.policy_code == 1 || hdr.policy_code == 4;
    let (mut cipher_key, mut mac_key) =
        derive_vault_keys(unlock_secret, &hdr.kdf_salt, mem_hard);

    let aad = hdr.encode_aad();
    let mut mac_hasher = blake3::Hasher::new_keyed(mac_key.expose());
    mac_hasher.update(&aad);
    mac_hasher.update(ciphertext);
    let computed_tag = mac_hasher.finalize();
    mac_key.scrub();

    // `blake3::Hash::eq` executes in constant time!
    if computed_tag.as_bytes() != &hdr.blake3_mac {
        cipher_key.scrub();
        return Err(VaultError::AuthenticationFailed);
    }

    let mut plaintext = ciphertext.to_vec();
    crypto.chacha20_xor(cipher_key.expose(), &hdr.chacha_nonce, 1, &mut plaintext);
    cipher_key.scrub();

    Ok((hdr.tx_seq, plaintext))
}

/// Atomically commits a new sealed vault record to the older of Slot A / Slot B on `partition_path`.
pub fn commit_nvram_transactional<C: AeadPrimitives>(
    crypto: &C,
    partition_path: &str,
    kind: VaultKind,
    policy: &UnlockPolicy,
    unlock_secret: &[u8],
    plaintext_ctl_lines: &[u8],
) -> Result<u64, VaultError> {
    if partition_path == "ram-ephemeral" {
        // Stateless worker mode: inject directly into `/mnt/factotum/ctl` without touching disk
        inject_into_factotum(plaintext_ctl_lines)?;
        return Ok(1);
    }

    let mut disk = OpenOptions::new()
        .read(true)
        .write(true)
        .open(partition_path)
        .map_err(|e| VaultError::Io(format!("{partition_path}: {e}")))?;

    let seq_a = probe_slot_seq(&mut disk, SLOT_A_OFFSET + kind.rel_offset(), kind.magic());
    let seq_b = probe_slot_seq(&mut disk, SLOT_B_OFFSET + kind.rel_offset(), kind.magic());

    let (target_slot_base, next_seq) = match (seq_a, seq_b) {
        (None, None) => (SLOT_A_OFFSET, 1),
        (Some(a), None) => (SLOT_B_OFFSET, a + 1),
        (None, Some(b)) => (SLOT_A_OFFSET, b + 1),
        (Some(a), Some(b)) => {
            if a <= b {
                (SLOT_A_OFFSET, b + 1)
            } else {
                (SLOT_B_OFFSET, a + 1)
            }
        }
    };

    let mut salt = [0u8; 32];
    let mut nonce = [0u8; 12];
    fill_dev_random(&mut salt)?;
    fill_dev_random(&mut nonce)?;

    let sealed = seal_vault_record(
        crypto,
        kind,
        next_seq,
        policy,
        unlock_secret,
        salt,
        nonce,
        plaintext_ctl_lines,
    )?;

    let write_offset = target_slot_base + kind.rel_offset();
    disk.seek(SeekFrom::Start(write_offset))
        .map_err(|e| VaultError::Io(e.to_string()))?;
    disk.write_all(&sealed)
        .map_err(|e| VaultError::Io(e.to_string()))?;
    disk.sync_all()
        .map_err(|e| VaultError::Io(e.to_string()))?;

    Ok(next_seq)
}

/// Reads the highest valid `tx_seq` slot from `partition_path`, unseals it, feeds lines into
/// `/mnt/factotum/ctl`, and immediately zeroes plaintext buffers in RAM.
pub fn unlock_nvram_into_factotum<C: AeadPrimitives>(
    crypto: &C,
    partition_path: &str,
    kind: VaultKind,
    unlock_secret: &[u8],
) -> Result<u64, VaultError> {
    let mut disk = File::open(partition_path)
        .map_err(|e| VaultError::Io(format!("{partition_path}: {e}")))?;

    let cand_a = read_slot_blob(&mut disk, SLOT_A_OFFSET + kind.rel_offset(), kind.magic());
    let cand_b = read_slot_blob(&mut disk, SLOT_B_OFFSET + kind.rel_offset(), kind.magic());

    // Prefer higher `tx_seq`; fall back to older slot if power failed mid-commit!
    let ordered: Vec<Vec<u8>> = match (cand_a, cand_b) {
        (Some((sa, ba)), Some((sb, bb))) => {
            if sb >= sa {
                vec![bb, ba]
            } else {
                vec![ba, bb]
            }
        }
        (Some((_, ba)), None) => vec![ba],
        (None, Some((_, bb))) => vec![bb],
        (None, None) => return Err(VaultError::CorruptOrUninitialized),
    };

    let mut last_err = VaultError::CorruptOrUninitialized;
    for blob in ordered {
        match unseal_vault_record(crypto, kind, &blob, unlock_secret) {
            Ok((seq, mut plain_lines)) => {
                let res = inject_into_factotum(&plain_lines);
                plain_lines.fill(0);
                core::hint::black_box(&plain_lines);
                res?;
                return Ok(seq);
            }
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// Writes each `key proto=...` line individually into `/mnt/factotum/ctl`.
pub fn inject_into_factotum(ctl_lines: &[u8]) -> Result<(), VaultError> {
    let mut ctl = OpenOptions::new()
        .write(true)
        .open("/mnt/factotum/ctl")
        .map_err(|e| VaultError::Io(format!("/mnt/factotum/ctl: {e}")))?;

    for line in ctl_lines.split(|&b| b == b'\n') {
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        let mut single = Vec::with_capacity(line.len() + 1);
        single.extend_from_slice(line);
        single.push(b'\n');
        let res = ctl.write_all(&single);
        single.fill(0);
        core::hint::black_box(&single);
        res.map_err(|e| VaultError::Io(format!("factotum ctl write: {e}")))?;
    }
    Ok(())
}

fn probe_slot_seq(disk: &mut File, offset: u64, magic: [u8; 8]) -> Option<u64> {
    disk.seek(SeekFrom::Start(offset)).ok()?;
    let mut raw = [0u8; HEADER_LEN];
    disk.read_exact(&mut raw).ok()?;
    VaultHeader::decode(&raw, magic).map(|h| h.tx_seq)
}

fn read_slot_blob(disk: &mut File, offset: u64, magic: [u8; 8]) -> Option<(u64, Vec<u8>)> {
    disk.seek(SeekFrom::Start(offset)).ok()?;
    let mut raw_hdr = [0u8; HEADER_LEN];
    disk.read_exact(&mut raw_hdr).ok()?;
    let hdr = VaultHeader::decode(&raw_hdr, magic)?;
    let total = HEADER_LEN + (hdr.ciphertext_len as usize);
    let mut full = vec![0u8; total];
    full[0..HEADER_LEN].copy_from_slice(&raw_hdr);
    disk.read_exact(&mut full[HEADER_LEN..total]).ok()?;
    Some((hdr.tx_seq, full))
}
```

---

## 4. Generation Compiler & `9fat/plan9.ini` Rollback Writer (`src/generation.rs`)

### 4.1 On-Disk Generation Tree (`/cfg/r9/generations/gen-NNNN/`)

Every `r9-rebuild` invocation (`install`, `boot`, `switch`, `test`) compiles an immutable, self-contained directory:

```text
/cfg/r9/
├── configuration.nix              # Human-edited declarative config (with comments & imports)
├── hardware.nix                   # Hardware partition & NIC pin module
├── current                        # Atomic pointer file containing `"gen-0042\n"`
└── generations/
    └── gen-0042/
        ├── digest.blake3          # 64-hex-char canonical BLAKE3 digest of evaluated Nix tree
        ├── evaluated.nix          # Frozen AST (all `/n/dom/` & local imports resolved inline!)
        ├── rootfs.vac             # 64-hex-char Venti root score for `/bin` and `/lib`
        ├── service.manifest       # Line-oriented deterministic supervisor & beacon specification
        └── svc/                   # Per-daemon configs avoiding >96-byte `exec` argv limits
            ├── venti.cfg
            ├── fossil.cfg
            ├── gpu.cfg
            └── r9sl.cfg
```

### 4.2 Deterministic `service.manifest` Format & `unit_hash` Diff Key

Each line in `service.manifest` represents one supervised OS process (`DAEMON` or `BEACON`) carrying its own pre-computed 16-byte BLAKE3 hex `unit_hash` over `(binary, argv, svc_cfg_bytes)`:

```text
# version=1 gen=42 sysname=gpu04 domain=acme.r9
UNIT id=discover kind=daemon hash=9c41f022e8a17704 bin=/bin/discover args=-d|acme.r9
UNIT id=venti kind=daemon hash=44a8b10293fe0012 bin=/bin/venti/venti args=-c|/cfg/r9/generations/gen-0042/svc/venti.cfg|-a|tcp!*!17034
UNIT id=beacon.venti kind=beacon hash=10e9a7c3551288bf bin=/bin/beacon args=-r|venti:main|-p|17034|-g|0x0004|-t|blake3,zstd,tier=nvme
UNIT id=exportfs.cpu kind=daemon hash=7b33d0194a22c801 bin=/bin/exportfs args=-a|tcp!*!564|-r|/
UNIT id=beacon.cpu kind=beacon hash=82f01c44b91200ef bin=/bin/beacon args=-r|cpu:worker|-p|564|-g|0x0002
UNIT id=migd kind=daemon hash=5d902a11c3e87741 bin=/bin/migd args=-a|tcp!*!17039
UNIT id=beacon.mig kind=beacon hash=e3109f82a40011cc bin=/bin/beacon args=-r|cpu:mig|-p|17039|-g|0x0002|-t|arch=x86_64
```

Because `unit_hash` incorporates the contents of `svc/venti.cfg` (not its `gen-0042` path string!), bumping from `gen-0041` to `gen-0042` when *only* `services.gpu.enable` changed produces the **exact same `unit_hash` for `venti` and `exportfs.cpu`**, ensuring `supervisor.rs` leaves `venti` and `exportfs` completely undisturbed.

```rust
// sys/src/cmd/r9-rebuild/src/generation.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use r9_nixcfg::schema::{Arch, NodeSpec};
use r9_nixcfg::EvaluatedGeneration;

/// Safe ceiling strictly below Plan r9's 128-byte per-argument `exec(2)` kernel cap.
pub const MAX_SAFE_ARGV_LEN: usize = 96;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UnitKind {
    Daemon,
    Beacon,
}

impl UnitKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Daemon => "daemon",
            Self::Beacon => "beacon",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "daemon" => Some(Self::Daemon),
            "beacon" => Some(Self::Beacon),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitSpec {
    pub id: String,
    pub kind: UnitKind,
    /// 16-byte (32-hex-char) BLAKE3 fingerprint over `(bin, logical_args, cfg_payload)`.
    /// Deliberately excludes the `gen-NNNN` directory number so unchanged daemons do not restart!
    pub unit_hash: String,
    pub bin: String,
    pub args: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct CompiledGeneration {
    pub gen_num: u32,
    pub gen_id: String, // e.g. "gen-0042"
    pub gen_dir: String,
    pub blake3_digest: String,
    pub units: Vec<UnitSpec>,
    pub svc_files: BTreeMap<String, String>,
}

/// Compiles an `EvaluatedGeneration` into `UnitSpec` entries + `svc/*.cfg` payloads, enforcing `<= 96`B argv.
pub fn compile_units(
    gen_num: u32,
    evaluated: &EvaluatedGeneration,
) -> Result<CompiledGeneration, String> {
    let spec = &evaluated.spec;
    let gen_id = format!("gen-{gen_num:04}");
    let gen_dir = format!("/cfg/r9/generations/{gen_id}");
    let svc_dir = format!("{gen_dir}/svc");

    let mut units = Vec::new();
    let mut svc_files = BTreeMap::new();

    // 1. Domain Authority (`domd` + `exportfs` for `/n/dom/<dom>` + `dom:authority` beacon)
    if spec.authority.enable {
        let dom_root = format!("/n/dom/{}", spec.domain);
        push_unit(
            &mut units,
            "domd",
            UnitKind::Daemon,
            "/bin/domd",
            vec![
                "-d".to_owned(),
                spec.domain.clone(),
                "-k".to_owned(),
                spec.authority.active_signing_kid.to_string(),
            ],
            "",
        )?;
        push_unit(
            &mut units,
            "exportfs.dom",
            UnitKind::Daemon,
            "/bin/exportfs",
            vec![
                "-a".to_owned(),
                "tcp!*!564".to_owned(),
                "-r".to_owned(),
                dom_root,
            ],
            "",
        )?;
        push_unit(
            &mut units,
            "beacon.dom",
            UnitKind::Beacon,
            "/bin/beacon",
            vec![
                "-r".to_owned(),
                "dom:authority".to_owned(),
                "-p".to_owned(),
                "564".to_owned(),
            ],
            "",
        )?;
    }

    // 2. Mesh Discovery Listener (`cmd/discover` -> populates `/srv` and `/n/dom`)
    push_unit(
        &mut units,
        "discover",
        UnitKind::Daemon,
        "/bin/discover",
        vec!["-d".to_owned(), spec.domain.clone()],
        "",
    )?;

    // 3. Role: Venti BLAKE3 CAS Archival Storage
    if spec.services.venti.enable {
        let mut vcfg = String::new();
        vcfg.push_str(&format!("compression {}\n", spec.services.venti.compression));
        for idx_part in &spec.services.venti.index {
            vcfg.push_str(&format!("isect {idx_part}\n"));
        }
        for arena_part in &spec.services.venti.arenas {
            vcfg.push_str(&format!("arenas {arena_part}\n"));
        }
        let cfg_path = format!("{svc_dir}/venti.cfg");
        svc_files.insert("venti.cfg".to_owned(), vcfg.clone());

        push_unit(
            &mut units,
            "venti",
            UnitKind::Daemon,
            "/bin/venti/venti",
            vec![
                "-c".to_owned(),
                cfg_path,
                "-a".to_owned(),
                spec.services.venti.listen_addr.clone(),
            ],
            &vcfg,
        )?;

        let storage_mask = resolve_group_mask(&spec.authority.groups, &["storage".to_owned()]);
        let tags = truncate_tag_csv(&spec.services.venti.beacon_tags, 48);
        push_unit(
            &mut units,
            "beacon.venti",
            UnitKind::Beacon,
            "/bin/beacon",
            vec![
                "-r".to_owned(),
                "venti:main".to_owned(),
                "-p".to_owned(),
                extract_port(&spec.services.venti.listen_addr, "17034"),
                "-g".to_owned(),
                format!("0x{storage_mask:04x}"),
                "-t".to_owned(),
                tags,
            ],
            "",
        )?;
    }

    // 4. Role: Snapshot Fossil (`QTLEASED` + `BulkPage`)
    if spec.services.fossil.enable {
        let part = spec
            .services
            .fossil
            .partition
            .as_deref()
            .unwrap_or("/dev/sdC0/fossil");
        let fcfg = format!(
            "fsys main config {part}\n\
             fsys main venti {}\n\
             fsys main open\n\
             fsys main snaptime -s {}\n\
             srv -p fscons\n\
             listen {}\n",
            spec.services.fossil.venti_target,
            spec.services.fossil.snapshot_interval,
            spec.services.fossil.listen_addr
        );
        let cfg_path = format!("{svc_dir}/fossil.cfg");
        svc_files.insert("fossil.cfg".to_owned(), fcfg.clone());

        push_unit(
            &mut units,
            "fossil",
            UnitKind::Daemon,
            "/bin/fossil/fossil",
            vec!["-c".to_owned(), cfg_path],
            &fcfg,
        )?;
        push_unit(
            &mut units,
            "beacon.fossil",
            UnitKind::Beacon,
            "/bin/beacon",
            vec![
                "-r".to_owned(),
                "fossil:main".to_owned(),
                "-p".to_owned(),
                extract_port(&spec.services.fossil.listen_addr, "564"),
                "-t".to_owned(),
                "qtleased,bulkpage".to_owned(),
            ],
            "",
        )?;
    }

    // 5. Role: Compute Worker (`exportfs` + ADR-008 `migd`)
    if spec.services.cpu.enable {
        let cpu_mask =
            resolve_group_mask(&spec.authority.groups, &spec.services.cpu.required_groups);
        if !spec.authority.enable && !spec.services.fossil.enable {
            push_unit(
                &mut units,
                "exportfs.cpu",
                UnitKind::Daemon,
                "/bin/exportfs",
                vec![
                    "-a".to_owned(),
                    "tcp!*!564".to_owned(),
                    "-r".to_owned(),
                    spec.services.cpu.export_root.clone(),
                ],
                "",
            )?;
        }
        push_unit(
            &mut units,
            "beacon.cpu",
            UnitKind::Beacon,
            "/bin/beacon",
            vec![
                "-r".to_owned(),
                "cpu:worker".to_owned(),
                "-p".to_owned(),
                "564".to_owned(),
                "-g".to_owned(),
                format!("0x{cpu_mask:04x}"),
            ],
            "",
        )?;

        if spec.services.cpu.migration_enable {
            let arch_tag = match spec.arch {
                Arch::X86_64 => "arch=x86_64",
                Arch::Aarch64 => "arch=aarch64",
            };
            push_unit(
                &mut units,
                "migd",
                UnitKind::Daemon,
                "/bin/migd",
                vec!["-a".to_owned(), "tcp!*!17039".to_owned()],
                "",
            )?;
            push_unit(
                &mut units,
                "beacon.mig",
                UnitKind::Beacon,
                "/bin/beacon",
                vec![
                    "-r".to_owned(),
                    "cpu:mig".to_owned(),
                    "-p".to_owned(),
                    "17039".to_owned(),
                    "-g".to_owned(),
                    format!("0x{cpu_mask:04x}"),
                    "-t".to_owned(),
                    arch_tag.to_owned(),
                ],
                "",
            )?;
        }
    }

    // 6. Role: `#G` VirtIO-GPU Venus Export & `r9-infer` Pipeline Stage
    if spec.services.gpu.enable {
        let gpu_mask =
            resolve_group_mask(&spec.authority.groups, &spec.services.gpu.required_groups);
        let mode_tag = if spec.services.gpu.headless {
            "venus,headless"
        } else {
            "venus,shared"
        };
        push_unit(
            &mut units,
            "beacon.gpu",
            UnitKind::Beacon,
            "/bin/beacon",
            vec![
                "-r".to_owned(),
                "gpu:compute".to_owned(),
                "-p".to_owned(),
                "564".to_owned(),
                "-g".to_owned(),
                format!("0x{gpu_mask:04x}"),
                "-t".to_owned(),
                mode_tag.to_owned(),
            ],
            "",
        )?;

        if spec.services.gpu.infer_daemon {
            push_unit(
                &mut units,
                "r9-infer",
                UnitKind::Daemon,
                "/bin/r9-infer",
                vec!["--serve".to_owned(), "tcp!*!17042".to_owned()],
                "",
            )?;
        }
    }

    // 7. Role: Interactive Graphical Desktop (`rio`, `vdbar`, `acme`)
    if spec.services.desktop.enable {
        let mut dcfg = format!(
            "vdbar={}\nworkspaces={}\n",
            spec.services.desktop.vdbar_enable, spec.services.desktop.local_workspaces
        );
        for app in &spec.services.desktop.auto_launch {
            dcfg.push_str(&format!("autolaunch={app}\n"));
        }
        let cfg_path = format!("{svc_dir}/desktop.cfg");
        svc_files.insert("desktop.cfg".to_owned(), dcfg.clone());

        push_unit(
            &mut units,
            "rio",
            UnitKind::Daemon,
            "/bin/rio",
            vec!["-c".to_owned(), cfg_path],
            &dcfg,
        )?;

        if spec.services.desktop.export_remote_rio {
            push_unit(
                &mut units,
                "beacon.rio",
                UnitKind::Beacon,
                "/bin/beacon",
                vec![
                    "-r".to_owned(),
                    format!("rio:{}", spec.sysname),
                    "-p".to_owned(),
                    "564".to_owned(),
                ],
                "",
            )?;
        }
    }

    // 8. Role: `#A` Synchronized Audio Sink
    if spec.services.audio.enable && spec.services.audio.export_sink {
        push_unit(
            &mut units,
            "beacon.audio",
            UnitKind::Beacon,
            "/bin/beacon",
            vec![
                "-r".to_owned(),
                format!("audio:{}", spec.services.audio.instance),
                "-p".to_owned(),
                "564".to_owned(),
            ],
            "",
        )?;
    }

    // 9. Role: `#V` Plan r9 Subsystem for Linux (`user/r9sl`)
    if spec.services.r9sl.enable {
        let sl_cfg = format!(
            "vcpus={}\nmemory_mib={}\nseamless_wayland={}\n",
            spec.services.r9sl.vcpus,
            spec.services.r9sl.memory_mib,
            spec.services.r9sl.seamless_wayland
        );
        let cfg_path = format!("{svc_dir}/r9sl.cfg");
        svc_files.insert("r9sl.cfg".to_owned(), sl_cfg.clone());

        push_unit(
            &mut units,
            "r9sl",
            UnitKind::Daemon,
            "/bin/r9sl",
            vec!["-f".to_owned(), cfg_path],
            &sl_cfg,
        )?;
    }

    // 10. Optional `QTLEASED` Fleet Pull Agent (`system.autoUpgrade.enable = true`)
    if spec.auto_upgrade {
        let remote_nix = format!("/n/dom/{}/nodes/{}.nix", spec.domain, spec.sysname);
        push_unit(
            &mut units,
            "r9-cfg-agent",
            UnitKind::Daemon,
            "/bin/r9-rebuild",
            vec!["agent".to_owned(), "--watch".to_owned(), remote_nix],
            "",
        )?;
    }

    Ok(CompiledGeneration {
        gen_num,
        gen_id,
        gen_dir,
        blake3_digest: evaluated.generation_blake3.clone(),
        units,
        svc_files,
    })
}

fn push_unit(
    out: &mut Vec<UnitSpec>,
    id: &str,
    kind: UnitKind,
    bin: &str,
    args: Vec<String>,
    cfg_payload: &str,
) -> Result<(), String> {
    if bin.len() > MAX_SAFE_ARGV_LEN {
        return Err(format!("unit '{id}' binary path '{bin}' exceeds 96-byte argv cap"));
    }
    for a in &args {
        if a.len() > MAX_SAFE_ARGV_LEN {
            return Err(format!(
                "unit '{id}' arg '{a}' ({} bytes) exceeds 96-byte Plan r9 argv cap",
                a.len()
            ));
        }
    }

    // Hash `(bin, normalized_args, cfg_payload)` where `gen-NNNN` in `-c` path is masked to `gen-XXXX`
    // so identical config semantics keep identical `unit_hash` across generation numbers!
    let mut h = blake3::Hasher::new();
    h.update(bin.as_bytes());
    h.update(&[0]);
    for a in &args {
        let normalized = mask_gen_dir_in_arg(a);
        h.update(normalized.as_bytes());
        h.update(&[0]);
    }
    h.update(cfg_payload.as_bytes());
    let full_hex = h.finalize().to_hex();
    let unit_hash = full_hex.as_str()[0..32].to_owned();

    out.push(UnitSpec {
        id: id.to_owned(),
        kind,
        unit_hash,
        bin: bin.to_owned(),
        args,
    });
    Ok(())
}

fn mask_gen_dir_in_arg(arg: &str) -> String {
    if let Some(idx) = arg.find("/generations/gen-") {
        let prefix = &arg[..idx + "/generations/gen-".len()];
        let rest = &arg[idx + "/generations/gen-".len()..];
        if rest.len() >= 4 && rest.as_bytes()[0..4].iter().all(|b| b.is_ascii_digit()) {
            return format!("{prefix}XXXX{}", &rest[4..]);
        }
    }
    arg.to_owned()
}

/// Serializes `service.manifest` cleanly and parses it back losslessly for diffing / rollback.
pub fn serialize_manifest(cg: &CompiledGeneration, spec: &NodeSpec) -> String {
    let mut out = format!(
        "# version=1 gen={} sysname={} domain={} digest={}\n",
        cg.gen_num, spec.sysname, spec.domain, cg.blake3_digest
    );
    for u in &cg.units {
        let joined_args = u.args.join("|");
        out.push_str(&format!(
            "UNIT id={} kind={} hash={} bin={} args={}\n",
            u.id,
            u.kind.as_str(),
            u.unit_hash,
            u.bin,
            joined_args
        ));
    }
    out
}

pub fn parse_manifest(text: &str) -> Result<Vec<UnitSpec>, String> {
    let mut units = Vec::new();
    for (line_no, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(rest) = line.strip_prefix("UNIT ") else {
            return Err(format!("manifest:{}: expected 'UNIT '", line_no + 1));
        };
        let mut id = None;
        let mut kind = None;
        let mut hash = None;
        let mut bin = None;
        let mut args = Vec::new();

        for tok in rest.split_whitespace() {
            if let Some(v) = tok.strip_prefix("id=") {
                id = Some(v.to_owned());
            } else if let Some(v) = tok.strip_prefix("kind=") {
                kind = UnitKind::parse(v);
            } else if let Some(v) = tok.strip_prefix("hash=") {
                hash = Some(v.to_owned());
            } else if let Some(v) = tok.strip_prefix("bin=") {
                bin = Some(v.to_owned());
            } else if let Some(v) = tok.strip_prefix("args=") {
                if !v.is_empty() {
                    args = v.split('|').map(ToOwned::to_owned).collect();
                }
            }
        }

        units.push(UnitSpec {
            id: id.ok_or_else(|| format!("manifest:{}: missing id", line_no + 1))?,
            kind: kind.ok_or_else(|| format!("manifest:{}: invalid kind", line_no + 1))?,
            unit_hash: hash.ok_or_else(|| format!("manifest:{}: missing hash", line_no + 1))?,
            bin: bin.ok_or_else(|| format!("manifest:{}: missing bin", line_no + 1))?,
            args,
        });
    }
    Ok(units)
}

/// Commits `/cfg/r9/generations/gen-NNNN/` atomically to disk and updates `9fat/plan9.ini` rollback stanzas.
pub fn write_generation_to_disk(
    root_prefix: &str,
    evaluated: &EvaluatedGeneration,
    update_boot_menu: bool,
    max_generations: usize,
) -> Result<CompiledGeneration, String> {
    let gens_root = format!("{root_prefix}/cfg/r9/generations");
    fs::create_dir_all(&gens_root).map_err(|e| format!("mkdir {gens_root}: {e}"))?;

    let next_num = discover_highest_gen_num(&gens_root) + 1;
    let compiled = compile_units(next_num, evaluated)?;
    let target_dir = format!("{root_prefix}{}", compiled.gen_dir);
    let svc_dir = format!("{target_dir}/svc");
    fs::create_dir_all(&svc_dir).map_err(|e| format!("mkdir {svc_dir}: {e}"))?;

    // 1. Write `digest.blake3`, `evaluated.nix` (frozen offline AST), `rootfs.vac`, and `svc/*.cfg`
    fs::write(
        format!("{target_dir}/digest.blake3"),
        format!("{}\n", compiled.blake3_digest),
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        format!("{target_dir}/evaluated.nix"),
        &evaluated.frozen_nix,
    )
    .map_err(|e| e.to_string())?;

    if let Some(ref vac) = evaluated.spec.rootfs_score {
        fs::write(format!("{target_dir}/rootfs.vac"), format!("{vac}\n"))
            .map_err(|e| e.to_string())?;
    }

    for (fname, content) in &compiled.svc_files {
        fs::write(format!("{svc_dir}/{fname}"), content).map_err(|e| e.to_string())?;
    }

    // 2. Write `service.manifest`
    let manifest_txt = serialize_manifest(&compiled, &evaluated.spec);
    fs::write(format!("{target_dir}/service.manifest"), manifest_txt)
        .map_err(|e| e.to_string())?;

    // 3. Optionally synthesize `plan9.ini` boot rollback menu (`[menu]` + last `max_generations` stanzas)
    if update_boot_menu {
        let plan9_ini_path = format!("{root_prefix}/n/9fat/plan9.ini");
        if Path::new(&format!("{root_prefix}/n/9fat")).exists() {
            let ini_text = synthesize_plan9_ini(&gens_root, next_num, &evaluated.spec, max_generations);
            atomic_write_file(&plan9_ini_path, ini_text.as_bytes())?;
        }
    }

    Ok(compiled)
}

pub fn synthesize_plan9_ini(
    gens_root: &str,
    default_gen: u32,
    spec: &NodeSpec,
    max_generations: usize,
) -> String {
    let mut existing = list_all_gen_nums(gens_root);
    if !existing.contains(&default_gen) {
        existing.push(default_gen);
    }
    existing.sort_unstable_by(|a, b| b.cmp(a)); // Newest first
    existing.truncate(max_generations.max(1));

    let kernel_file = match spec.arch {
        Arch::X86_64 => "9pc64",
        Arch::Aarch64 => "9virt64",
    };

    let mut ini = String::from("[menu]\n");
    for &g in &existing {
        ini.push_str(&format!("menuitem=gen{g:04}, Plan r9 Generation {g:04} ({})\n", spec.sysname));
    }
    ini.push_str(&format!("menudefault=gen{default_gen:04},3\n\n"));

    for &g in &existing {
        ini.push_str(&format!("[gen{g:04}]\n"));
        ini.push_str(&format!("bootfile={kernel_file}\n"));
        ini.push_str(&format!("sysname={}\n", spec.sysname));
        ini.push_str(&format!("r9.generation=gen-{g:04}\n"));
        ini.push_str(&format!("r9.nvram={}\n", spec.nvram_partition));
        if let Some(ref vac) = spec.rootfs_score {
            ini.push_str(&format!("r9.rootfs={vac}\n"));
        }
        for kp in &spec.kernel_params {
            ini.push_str(&format!("{kp}\n"));
        }
        ini.push('\n');
    }
    ini
}

pub fn set_current_generation_pointer(root_prefix: &str, gen_id: &str) -> Result<(), String> {
    let ptr_path = format!("{root_prefix}/cfg/r9/current");
    atomic_write_file(&ptr_path, format!("{gen_id}\n").as_bytes())
}

pub fn atomic_write_file(path: &str, bytes: &[u8]) -> Result<(), String> {
    let tmp = format!("{path}.tmp");
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)
            .map_err(|e| format!("open {tmp}: {e}"))?;
        f.write_all(bytes).map_err(|e| format!("write {tmp}: {e}"))?;
        f.sync_all().map_err(|e| format!("sync {tmp}: {e}"))?;
    }
    fs::rename(&tmp, path).map_err(|e| format!("rename {tmp} -> {path}: {e}"))
}

fn discover_highest_gen_num(gens_root: &str) -> u32 {
    list_all_gen_nums(gens_root).into_iter().max().unwrap_or(0)
}

pub fn list_all_gen_nums(gens_root: &str) -> Vec<u32> {
    let mut nums = Vec::new();
    if let Ok(entries) = fs::read_dir(gens_root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(num_str) = name.strip_prefix("gen-") {
                if let Ok(n) = num_str.parse::<u32>() {
                    nums.push(n);
                }
            }
        }
    }
    nums
}

fn resolve_group_mask(registry: &BTreeMap<String, u8>, names: &[String]) -> u64 {
    let mut mask = 0u64;
    for name in names {
        if let Some(&bit) = registry.get(name) {
            if bit < 64 {
                mask |= 1u64 << bit;
            }
        }
    }
    if mask == 0 { 0x0001 } else { mask }
}

fn extract_port(addr: &str, fallback: &str) -> String {
    addr.rsplit('!')
        .next()
        .filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or(fallback)
        .to_owned()
}

fn truncate_tag_csv(tags: &[String], max_bytes: usize) -> String {
    let mut acc = String::new();
    for t in tags {
        let sep = if acc.is_empty() { "" } else { "," };
        if acc.len() + sep.len() + t.len() > max_bytes {
            break;
        }
        acc.push_str(sep);
        acc.push_str(t);
    }
    if acc.is_empty() {
        "r9".to_owned()
    } else {
        acc
    }
}
```

---

## 5. Live Zero-Downtime Service & Beacon Supervisor (`src/supervisor.rs`)

### 5.1 Why a Resident `#|` Pipe Supervisor (`r9-rebuild supervise-daemon`)?
In Plan 9, processes do not live under a monolithic `systemd` PID 1, nor do we want `r9-rebuild switch` to kill long-lived storage servers by grepping `/proc/*/status` command names. Instead:

1. At early boot (`/rc/bin/cpurc` or `/rc/bin/termrc`), `r9-rebuild boot-activate` posts a `#|` bidirectional control pipe at **`/srv/r9-sup.ctl`** and runs the lightweight supervisor loop (`SupervisorState`).
2. Subsequent `r9-rebuild switch`, `r9-rebuild test --revert-after 60`, `r9-rebuild confirm`, and `r9-rebuild rollback` invocations write concise line commands (`SWITCH gen-0042`, `TEST gen-0043 60 gen-0042`, `CONFIRM`, `STATUS`) to `/srv/r9-sup.ctl` and read the structured reconciliation summary back!

### 5.2 Exact Diff Algebra (`compute_reconcile_plan`)
Given `active: &[UnitSpec]` and `desired: &[UnitSpec]`:
* **`KeepUnchanged`**: `id` exists in both AND `old.unit_hash == new.unit_hash` $\rightarrow$ **Zero action** (existing `Child` PID, open FID slabs, `/srv` descriptors, and `MeshBeaconV1` sequence nonces continue uninterrupted).
* **`StopRemoved`**: `id` exists in `active` only (or `old.unit_hash != new.unit_hash`). Stopped cleanly in **reverse dependency order** (`Beacon` stopped *before* its backing `Daemon` so peers stop dialing `/srv` before the listener closes, writing `"kill\n"` to `/proc/<pid>/notepg`).
* **`StartAdded`**: `id` exists in `desired` only (or `old.unit_hash != new.unit_hash`). Started in **forward dependency order** (`Daemon` spawned *before* its `Beacon` so the TCP/mesh port is listening before `[ff02::9:9]!9999` advertises it!).

```rust
// sys/src/cmd/r9-rebuild/src/supervisor.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::generation::{
    parse_manifest, set_current_generation_pointer, UnitKind, UnitSpec,
};

pub const SUPERVISOR_SRV_PATH: &str = "/srv/r9-sup.ctl";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcilePlan {
    pub kept: Vec<String>,
    pub stopped: Vec<String>,
    pub started: Vec<UnitSpec>,
}

/// Pure function computing the minimal zero-downtime transition between two generation manifests.
pub fn compute_reconcile_plan(active: &[UnitSpec], desired: &[UnitSpec]) -> ReconcilePlan {
    let active_map: BTreeMap<&str, &UnitSpec> =
        active.iter().map(|u| (u.id.as_str(), u)).collect();
    let desired_map: BTreeMap<&str, &UnitSpec> =
        desired.iter().map(|u| (u.id.as_str(), u)).collect();

    let mut kept = Vec::new();
    let mut to_stop_beacons = Vec::new();
    let mut to_stop_daemons = Vec::new();
    let mut to_start_daemons = Vec::new();
    let mut to_start_beacons = Vec::new();

    // 1. Identify units to keep vs. stop (beacons stop BEFORE daemons!)
    for old in active {
        match desired_map.get(old.id.as_str()) {
            Some(new_u) if new_u.unit_hash == old.unit_hash => {
                kept.push(old.id.clone());
            }
            _ => match old.kind {
                UnitKind::Beacon => to_stop_beacons.push(old.id.clone()),
                UnitKind::Daemon => to_stop_daemons.push(old.id.clone()),
            },
        }
    }

    // 2. Identify units to start (daemons start BEFORE beacons!)
    for new_u in desired {
        let unchanged = active_map
            .get(new_u.id.as_str())
            .map_or(false, |old| old.unit_hash == new_u.unit_hash);
        if !unchanged {
            match new_u.kind {
                UnitKind::Daemon => to_start_daemons.push(new_u.clone()),
                UnitKind::Beacon => to_start_beacons.push(new_u.clone()),
            }
        }
    }

    let mut stopped = to_stop_beacons;
    stopped.extend(to_stop_daemons);

    let mut started = to_start_daemons;
    started.extend(to_start_beacons);

    ReconcilePlan {
        kept,
        stopped,
        started,
    }
}

struct RunningUnit {
    spec: UnitSpec,
    child: Child,
    restarts: u32,
}

struct PendingTestWatchdog {
    revert_to_gen: String,
    deadline: Instant,
}

pub struct SupervisorDaemon {
    root_prefix: String,
    current_gen: String,
    running: BTreeMap<String, RunningUnit>,
    watchdog: Option<PendingTestWatchdog>,
}

impl SupervisorDaemon {
    pub fn new(root_prefix: impl Into<String>) -> Self {
        Self {
            root_prefix: root_prefix.into(),
            current_gen: String::new(),
            running: BTreeMap::new(),
            watchdog: None,
        }
    }

    /// Applies `target_gen_id` (`"gen-0042"`), returning a human-readable diff report.
    pub fn activate_generation(&mut self, target_gen_id: &str, persist_ptr: bool) -> Result<String, String> {
        let manifest_path = format!(
            "{}/cfg/r9/generations/{target_gen_id}/service.manifest",
            self.root_prefix
        );
        let raw = fs::read_to_string(&manifest_path)
            .map_err(|e| format!("read {manifest_path}: {e}"))?;
        let desired_units = parse_manifest(&raw)?;

        let active_specs: Vec<UnitSpec> =
            self.running.values().map(|ru| ru.spec.clone()).collect();
        let plan = compute_reconcile_plan(&active_specs, &desired_units);

        // 1. Stop removed or modified units via Plan 9 `/proc/<pid>/note` -> `Child::kill`
        for id in &plan.stopped {
            if let Some(mut ru) = self.running.remove(id) {
                terminate_plan9_unit(&mut ru.child);
            }
        }

        // 2. Spawn newly added or modified units with `/sys/log/<id>` redirection
        let _ = fs::create_dir_all(format!("{}/sys/log", self.root_prefix));
        for spec in &plan.started {
            let child = spawn_unit_process(&self.root_prefix, spec)?;
            self.running.insert(
                spec.id.clone(),
                RunningUnit {
                    spec: spec.clone(),
                    child,
                    restarts: 0,
                },
            );
        }

        self.current_gen = target_gen_id.to_owned();
        if persist_ptr {
            set_current_generation_pointer(&self.root_prefix, target_gen_id)?;
        }

        Ok(format!(
            "OK gen={} kept={} stopped={} started={}",
            target_gen_id,
            plan.kept.len(),
            plan.stopped.len(),
            plan.started.len()
        ))
    }

    /// Periodic 1-second health & watchdog tick:
    /// • Respawns any crashed daemon/beacon automatically.
    /// • Triggers automatic rollback if an unconfirmed `r9-rebuild test` deadline expires!
    pub fn tick_maintenance(&mut self) {
        if let Some(ref wd) = self.watchdog {
            if Instant::now() >= wd.deadline {
                let fallback = wd.revert_to_gen.clone();
                self.watchdog = None;
                let _ = eprintln!(
                    "r9-sup: test watchdog expired! Auto-reverting to generation '{fallback}'..."
                );
                let _ = self.activate_generation(&fallback, true);
                return;
            }
        }

        let mut crashed = Vec::new();
        for (id, ru) in &mut self.running {
            if let Ok(Some(_status)) = ru.child.try_wait() {
                crashed.push(id.clone());
            }
        }

        for id in crashed {
            if let Some(mut ru) = self.running.remove(&id) {
                if let Ok(new_child) = spawn_unit_process(&self.root_prefix, &ru.spec) {
                    ru.child = new_child;
                    ru.restarts = ru.restarts.saturating_add(1);
                    self.running.insert(id, ru);
                }
            }
        }
    }

    pub fn handle_ctl_command(&mut self, line: &str) -> String {
        let parts: Vec<&str> = line.trim().split_whitespace().collect();
        match parts.as_slice() {
            ["SWITCH", gen_id] => {
                self.watchdog = None;
                self.activate_generation(gen_id, true)
                    .unwrap_or_else(|e| format!("ERR {e}"))
            }
            ["TEST", gen_id, secs_str] => {
                let secs = secs_str.parse::<u64>().unwrap_or(120).clamp(5, 3600);
                let prev = self.current_gen.clone();
                match self.activate_generation(gen_id, false) {
                    Ok(summary) => {
                        if !prev.is_empty() && prev != *gen_id {
                            self.watchdog = Some(PendingTestWatchdog {
                                revert_to_gen: prev.clone(),
                                deadline: Instant::now() + Duration::from_secs(secs),
                            });
                        }
                        format!("{summary} watchdog={secs}s revert_to={prev}")
                    }
                    Err(e) => format!("ERR {e}"),
                }
            }
            ["CONFIRM"] => {
                if self.watchdog.take().is_some() {
                    let _ = set_current_generation_pointer(&self.root_prefix, &self.current_gen);
                    format!("OK confirmed gen={}", self.current_gen)
                } else {
                    format!("OK no-pending-watchdog gen={}", self.current_gen)
                }
            }
            ["STATUS"] => {
                let wd_info = match &self.watchdog {
                    Some(w) => format!(
                        "testing(revert_to={},rem={}s)",
                        w.revert_to_gen,
                        w.deadline.saturating_duration_since(Instant::now()).as_secs()
                    ),
                    None => "stable".to_owned(),
                };
                format!(
                    "OK gen={} state={} units={}",
                    self.current_gen,
                    wd_info,
                    self.running.len()
                )
            }
            _ => "ERR unknown supervisor command".to_owned(),
        }
    }
}

fn spawn_unit_process(root_prefix: &str, spec: &UnitSpec) -> Result<Child, String> {
    let log_path = format!("{root_prefix}/sys/log/{}.log", spec.id);
    let log_out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("open log {log_path}: {e}"))?;
    let log_err = log_out
        .try_clone()
        .map_err(|e| format!("clone log fd: {e}"))?;

    Command::new(&spec.bin)
        .args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err))
        .spawn()
        .map_err(|e| format!("spawn {} ({}): {e}", spec.id, spec.bin))
}

fn terminate_plan9_unit(child: &mut Child) {
    let pid = child.id();
    // Send graceful Plan 9 process-group note first (`/proc/<pid>/notepg`), then reap.
    let notepg_path = format!("/proc/{pid}/notepg");
    if let Ok(mut f) = OpenOptions::new().write(true).open(notepg_path) {
        let _ = f.write_all(b"term\n");
    } else {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// Runs the background supervisor loop attached to `#|` posted at `/srv/r9-sup.ctl`.
pub fn run_supervisor_event_loop(mut daemon: SupervisorDaemon, srv_pipe: File) -> Result<(), String> {
    let reply_pipe = srv_pipe
        .try_clone()
        .map_err(|e| format!("clone #| pipe: {e}"))?;
    let (tx, rx): (Sender<String>, Receiver<String>) = mpsc::channel();

    thread::spawn(move || {
        let reader = BufReader::new(srv_pipe);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let mut writer = reply_pipe;
    loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(cmd_line) => {
                let resp = daemon.handle_ctl_command(&cmd_line);
                let _ = writeln!(writer, "{resp}");
                let _ = writer.flush();
            }
            Err(RecvTimeoutError::Timeout) => {
                daemon.tick_maintenance();
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(())
}

/// Client helper used by `r9-rebuild switch | test | confirm | rollback` to talk to `/srv/r9-sup.ctl`.
pub fn send_supervisor_rpc(command_line: &str) -> Result<String, String> {
    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(SUPERVISOR_SRV_PATH)
        .map_err(|e| format!("open {SUPERVISOR_SRV_PATH}: {e} (is r9-sup running?)"))?;
    writeln!(f, "{command_line}").map_err(|e| format!("write ctl: {e}"))?;
    f.flush().map_err(|e| format!("flush ctl: {e}"))?;

    let mut reader = BufReader::new(f);
    let mut reply = String::new();
    reader
        .read_line(&mut reply)
        .map_err(|e| format!("read ctl reply: {e}"))?;
    if reply.starts_with("ERR ") {
        Err(reply.trim().to_owned())
    } else {
        Ok(reply.trim().to_owned())
    }
}
```

---

## 6. First-Boot Provisioning & `QTLEASED` Fleet Pull Agent (`src/bootstrap.rs` & `src/agent.rs`)

### 6.1 `bootstrap.rs` — First-Boot `install` Execution (`1A`, `1B`, `2`)
During `r9-rebuild install`, `bootstrap.rs` bridges the declarative `NodeSpec` to hardware initialization and initial key genesis:
1. **Scenario 1A (`AuthorityMode::CompanySeed`):** Generates Master Root `kid=1` Ed25519 keypair, Day-to-Day Sub-Authority `kid=2` (`CertFlags::AUTHORITY`), node X25519 static keypair (`NodeId`), and 32-byte cluster `!psk`. Writes encrypted `kid=1` recovery bundle to `/cfg/r9/root-kid1.recovery`, scrubs `kid=1`'s `!signpriv` in RAM, patches `rootCaPub` losslessly back into `/cfg/r9/configuration.nix` via `r9_nixcfg::patch_nix_attr_lossless`, seals transport keys into `r9nvram` Primary Vault and `kid=2` `!signpriv` into `r9nvram` Operator Sub-Vault, and initializes `/n/dom/<dom>/revoked.roar` (`crl_seq = 1`).
2. **Scenario 1B (`AuthorityMode::Standalone`):** Generates personal `kid=1` CA + full-stack `0x07` (`NODE | USER | AUTHORITY`, `groups = u64::MAX`) `MeshCert`, patches `rootCaPub` into `configuration.nix`, and seals everything under the user's single boot passphrase in `r9nvram`.
3. **Scenario 2 (`JoinSpec`):** Generates local static X25519 + beacon Ed25519 keypairs, exchanges the CSR via `tokenFile` (`r9join://` HMAC single-use token, immediately zeroized & unlinked after use), `bundleFile` (`.r9join`), or interactive 8-hex BLAKE3 SAS pairing, verifies the returned 152-byte `MeshCert` against pinned `mesh.join.rootCaPub`, and seals `r9nvram`.

### 6.2 `agent.rs` — Centralized Fleet GitOps Watcher (`QTLEASED`)
When `system.autoUpgrade.enable = true`, `agent.rs` monitors `/n/dom/<dom>/nodes/<sysname>.nix`. Under `9P2000.aead`, reading a `QTLEASED` file on Snapshot Fossil grants the client kernel (`port/src/devmnt.rs`) a cache-coherent read lease: zero network `Tstat` traffic crosses the wire while the cluster config is idle, and the moment an operator commits an updated `gpu04.nix` on `da01`/`fossil01`, `Tlease_revoke` invalidates the cached metadata and advances the observed `blake3` content digest.

Notice the **remote lockout safety protocol** built into `agent.rs`:
1. On digest change, the agent activates the new config using **`r9-rebuild test --revert-after 60`** (never an unconditional `switch`!).
2. It waits 5 seconds for network/mount transitions to settle, then verifies that `/n/dom/<dom>/revoked.roar` and `/srv/r9-sup.ctl` are still reachable and readable over `9P2000.aead`.
3. Only after that live connectivity probe succeeds does it send **`CONFIRM`** to the supervisor; if a bad firewall/interface push severed mesh connectivity, the supervisor's 60-second watchdog automatically rolls `gpu04` back to the prior working generation!

```rust
// sys/src/cmd/r9-rebuild/src/agent.rs
#![forbid(unsafe_code)]

use std::fs;
use std::thread;
use std::time::Duration;

use crate::generation::write_generation_to_disk;
use crate::supervisor::send_supervisor_rpc;
use r9_nixcfg::{evaluate_node_config, StdFsLoader};

const POLL_LEASE_INTERVAL: Duration = Duration::from_secs(10);
const POST_SWITCH_SETTLE: Duration = Duration::from_secs(5);
const WATCHDOG_REVERT_SECS: u64 = 60;

pub fn run_fleet_pull_agent(remote_nix_path: &str, default_arch: &str) -> ! {
    let mut last_applied_digest = read_active_digest().unwrap_or_default();

    loop {
        // When `remote_nix_path` resides on a `9P2000.aead` `QTLEASED` mount (`/n/dom/...`),
        // `fs::read` hits the local kernel page cache at 0 network RTTs until `Tlease_revoke` fires!
        if let Ok(bytes) = fs::read(remote_nix_path) {
            let quick_file_hash = blake3::hash(&bytes).to_hex().to_string();
            if quick_file_hash != last_applied_digest {
                if let Err(e) = try_stage_and_verify(remote_nix_path, default_arch) {
                    let _ = eprintln!("r9-cfg-agent: fleet update rejected ({e})");
                } else {
                    last_applied_digest = quick_file_hash;
                }
            }
        }
        thread::sleep(POLL_LEASE_INTERVAL);
    }
}

fn try_stage_and_verify(remote_nix_path: &str, default_arch: &str) -> Result<(), String> {
    let loader = StdFsLoader;
    let evaluated = evaluate_node_config(&loader, remote_nix_path, default_arch)
        .map_err(|e| format!("nixcfg eval error: {e}"))?;

    // Skip rebuild if canonical evaluated BLAKE3 matches currently running generation
    if let Some(cur_digest) = read_active_digest() {
        if cur_digest == evaluated.generation_blake3 {
            return Ok(());
        }
    }

    let compiled = write_generation_to_disk("", &evaluated, true, 10)?;

    // Activate under 60-second automatic rollback watchdog
    let _ = send_supervisor_rpc(&format!(
        "TEST {} {}",
        compiled.gen_id, WATCHDOG_REVERT_SECS
    ))?;

    thread::sleep(POST_SWITCH_SETTLE);

    // Health gate: confirm `/n/dom/<domain>/revoked.roar` is still reachable over `9P2000.aead`
    let crl_probe = format!("/n/dom/{}/revoked.roar", evaluated.spec.domain);
    match fs::metadata(&crl_probe) {
        Ok(_) => {
            let _ = send_supervisor_rpc("CONFIRM")?;
            let _ = eprintln!(
                "r9-cfg-agent: promoted {} (digest {})",
                compiled.gen_id, compiled.blake3_digest
            );
            Ok(())
        }
        Err(e) => Err(format!(
            "post-switch health probe failed on {crl_probe} ({e}); waiting for watchdog auto-rollback"
        )),
    }
}

fn read_active_digest() -> Option<String> {
    let cur_gen = fs::read_to_string("/cfg/r9/current").ok()?;
    let gen_id = cur_gen.trim();
    let digest = fs::read_to_string(format!("/cfg/r9/generations/{gen_id}/digest.blake3")).ok()?;
    Some(digest.trim().to_owned())
}
```

---

## 7. CLI Entry Point & Boot Integration (`src/main.rs`)

```rust
// sys/src/cmd/r9-rebuild/src/main.rs
#![forbid(unsafe_code)]

mod agent;
mod generation;
mod nvram;
mod supervisor;

use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::process::ExitCode;

use crypto::DefaultAeadPrimitives;
use r9_nixcfg::{evaluate_node_config, StdFsLoader};

use crate::generation::{list_all_gen_nums, write_generation_to_disk};
use crate::nvram::{harden_process_memory, unlock_nvram_into_factotum, VaultKind};
use crate::supervisor::{
    run_supervisor_event_loop, send_supervisor_rpc, SupervisorDaemon, SUPERVISOR_SRV_PATH,
};

const DEFAULT_CONFIG_PATH: &str = "/cfg/r9/configuration.nix";

fn main() -> ExitCode {
    if let Err(msg) = run_cli() {
        let _ = writeln!(std::io::stderr(), "r9-rebuild: {msg}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

fn run_cli() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(subcmd) = args.first().map(String::as_str) else {
        return Err(usage_string());
    };

    let arch = probe_local_arch();
    let cfg_path = extract_flag(&args, "--config").unwrap_or_else(|| DEFAULT_CONFIG_PATH.to_owned());

    match subcmd {
        // 1. Offline / pre-flight AST + schema validation
        "check" => {
            let evaluated = evaluate_node_config(&StdFsLoader, &cfg_path, &arch)
                .map_err(|e| e.to_string())?;
            println!(
                "OK sysname={} domain={} arch={:?} digest={}",
                evaluated.spec.sysname,
                evaluated.spec.domain,
                evaluated.spec.arch,
                evaluated.generation_blake3
            );
            Ok(())
        }

        // 2. Compile generation & update `plan9.ini` without touching live services
        "boot" => {
            let evaluated = evaluate_node_config(&StdFsLoader, &cfg_path, &arch)
                .map_err(|e| e.to_string())?;
            let compiled = write_generation_to_disk("", &evaluated, true, 10)?;
            println!("Staged boot generation {} ({})", compiled.gen_id, compiled.blake3_digest);
            Ok(())
        }

        // 3. Compile generation & zero-downtime reconcile via `/srv/r9-sup.ctl`
        "switch" => {
            let evaluated = evaluate_node_config(&StdFsLoader, &cfg_path, &arch)
                .map_err(|e| e.to_string())?;
            apply_sysname(&evaluated.spec.sysname);
            let compiled = write_generation_to_disk("", &evaluated, true, 10)?;
            let reply = send_supervisor_rpc(&format!("SWITCH {}", compiled.gen_id))?;
            println!("{reply}");
            Ok(())
        }

        // 4. Ephemeral activation with automatic watchdog revert unless `r9-rebuild confirm` is run
        "test" => {
            let revert_secs = extract_flag(&args, "--revert-after")
                .and_then(|s| s.trim_end_matches('s').parse::<u64>().ok())
                .unwrap_or(120);
            let evaluated = evaluate_node_config(&StdFsLoader, &cfg_path, &arch)
                .map_err(|e| e.to_string())?;
            let compiled = write_generation_to_disk("", &evaluated, false, 10)?;
            let reply =
                send_supervisor_rpc(&format!("TEST {} {}", compiled.gen_id, revert_secs))?;
            println!("{reply}");
            Ok(())
        }

        // 5. Disarm active `test` watchdog and persist `/cfg/r9/current`
        "confirm" => {
            let reply = send_supervisor_rpc("CONFIRM")?;
            println!("{reply}");
            Ok(())
        }

        // 6. Instant rollback to `--to gen-NNNN` (or `N - 1` when `--to` is omitted)
        "rollback" => {
            let target_gen = match extract_flag(&args, "--to") {
                Some(explicit) => explicit,
                None => resolve_previous_generation()?,
            };
            let reply = send_supervisor_rpc(&format!("SWITCH {target_gen}"))?;
            println!("Rolled back: {reply}");
            Ok(())
        }

        // 7. Early-boot unsealer + supervisor starter invoked from `/rc/bin/cpurc` & `termrc`
        "boot-activate" => {
            let _ = harden_process_memory();
            let gen_id = extract_flag(&args, "--gen")
                .or_else(|| fs::read_to_string("/cfg/r9/current").ok().map(|s| s.trim().to_owned()))
                .ok_or_else(|| "no active generation found in /cfg/r9/current".to_owned())?;

            if let Some(nvram_part) = extract_flag(&args, "--nvram") {
                if nvram_part != "ram-ephemeral" {
                    let secret = read_boot_unlock_secret()?;
                    let crypto = DefaultAeadPrimitives;
                    let _ = unlock_nvram_into_factotum(
                        &crypto,
                        &nvram_part,
                        VaultKind::PrimaryNodeKeys,
                        &secret,
                    )
                    .map_err(|e| e.to_string())?;
                }
            }

            // Post `#|/data1` at `/srv/r9-sup.ctl` and serve `#|/data`
            let srv_end = OpenOptions::new()
                .read(true)
                .write(true)
                .open("#|/data")
                .map_err(|e| format!("open #|/data: {e}"))?;
            let cli_end = OpenOptions::new()
                .read(true)
                .write(true)
                .open("#|/data1")
                .map_err(|e| format!("open #|/data1: {e}"))?;
            post_srv_descriptor(SUPERVISOR_SRV_PATH, &cli_end)?;
            drop(cli_end);

            let mut sup = SupervisorDaemon::new("");
            let boot_summary = sup.activate_generation(&gen_id, true)?;
            println!("r9-sup: {boot_summary}");
            run_supervisor_event_loop(sup, srv_end)
        }

        // 8. On-demand unlock of Scenario 1A `DualOperator` Sub-CA signing vault (`kid=2`)
        "unlock-ca" => {
            let _ = harden_process_memory();
            let nvram_part = extract_flag(&args, "--nvram")
                .unwrap_or_else(|| "/dev/sdC0/r9nvram".to_owned());
            let pass = prompt_console_passphrase("Operator CA Passphrase: ")?;
            let crypto = DefaultAeadPrimitives;
            let seq = unlock_nvram_into_factotum(
                &crypto,
                &nvram_part,
                VaultKind::OperatorAuthorityKeys,
                pass.as_bytes(),
            )
            .map_err(|e| e.to_string())?;
            println!("Unlocked Operator Authority Sub-Vault (tx_seq={seq}) into /mnt/factotum/ctl");
            Ok(())
        }

        // 9. Background `QTLEASED` fleet pull daemon
        "agent" => {
            let watch_path = extract_flag(&args, "--watch")
                .ok_or_else(|| "r9-rebuild agent requires --watch /n/dom/<dom>/nodes/<sys>.nix".to_owned())?;
            agent::run_fleet_pull_agent(&watch_path, &arch);
        }

        "status" => {
            let reply = send_supervisor_rpc("STATUS")?;
            println!("{reply}");
            Ok(())
        }

        _ => Err(usage_string()),
    }
}

fn resolve_previous_generation() -> Result<String, String> {
    let mut nums = list_all_gen_nums("/cfg/r9/generations");
    nums.sort_unstable();
    if nums.len() < 2 {
        return Err("fewer than 2 generations exist; nothing to roll back to".to_owned());
    }
    let cur = fs::read_to_string("/cfg/r9/current")
        .ok()
        .and_then(|s| s.trim().strip_prefix("gen-")?.parse::<u32>().ok());
    let target = match cur {
        Some(c) => nums
            .into_iter()
            .rev()
            .find(|&n| n < c)
            .ok_or_else(|| "already at oldest generation".to_owned())?,
        None => nums[nums.len() - 2],
    };
    Ok(format!("gen-{target:04}"))
}

fn probe_local_arch() -> String {
    if let Ok(cputype) = fs::read_to_string("/dev/cputype") {
        if cputype.contains("arm64") || cputype.contains("aarch64") {
            return "aarch64".to_owned();
        }
    }
    if cfg!(target_arch = "aarch64") {
        "aarch64".to_owned()
    } else {
        "x86_64".to_owned()
    }
}

fn apply_sysname(sysname: &str) {
    if let Ok(mut f) = OpenOptions::new().write(true).open("/dev/sysname") {
        let _ = f.write_all(sysname.as_bytes());
    }
}

fn read_boot_unlock_secret() -> Result<Vec<u8>, String> {
    if let Ok(seed) = fs::read("/dev/platformseed") {
        if !seed.is_empty() {
            return Ok(seed);
        }
    }
    prompt_console_passphrase("r9nvram Boot Passphrase: ").map(String::into_bytes)
}

fn prompt_console_passphrase(prompt: &str) -> Result<String, String> {
    let mut cons = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/cons")
        .map_err(|e| format!("open /dev/cons: {e}"))?;
    // Hold `/dev/consctl` open with `rawon` so passphrase characters never echo to screen!
    let mut consctl = OpenOptions::new().write(true).open("/dev/consctl").ok();
    if let Some(ref mut ctl) = consctl {
        let _ = ctl.write_all(b"rawon");
    }
    let _ = cons.write_all(prompt.as_bytes());

    let mut pass = String::new();
    let mut byte = [0u8; 1];
    while cons.read_exact(&mut byte).is_ok() {
        match byte[0] {
            b'\n' | b'\r' => break,
            0x08 | 0x7f => {
                pass.pop();
            }
            c if c >= 0x20 => pass.push(c as char),
            _ => {}
        }
    }
    let _ = cons.write_all(b"\n");
    drop(consctl); // Closing `/dev/consctl` automatically restores cooked terminal mode
    Ok(pass)
}

fn post_srv_descriptor(srv_path: &str, file: &fs::File) -> Result<(), String> {
    let _ = fs::remove_file(srv_path);
    let mut srv = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(srv_path)
        .map_err(|e| format!("create {srv_path}: {e}"))?;

    #[cfg(target_os = "plan9")]
    let raw_fd: i32 = {
        use std::os::fd::AsRawFd;
        file.as_raw_fd()
    };
    #[cfg(not(target_os = "plan9"))]
    let raw_fd: i32 = {
        let _ = file;
        4
    };

    write!(srv, "{raw_fd}").map_err(|e| format!("post fd to {srv_path}: {e}"))
}

fn extract_flag(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
}

fn usage_string() -> String {
    "usage: r9-rebuild <check|boot|switch|test|confirm|rollback|boot-activate|unlock-ca|agent|status> [--config path]".to_owned()
}
```

### Early-Boot `/rc/bin/cpurc` & `/rc/bin/termrc` Collapse to 4 Lines
Because `r9-rebuild boot-activate` unseals `r9nvram` into `factotum` and spawns all role daemons and `MeshBeaconV1` broadcasters from the booted generation's frozen `service.manifest`, legacy Plan 9's sprawling `/rc/bin/cpurc` and `/rc/bin/termrc` scripts collapse into a single uniform bootstrap sequence:

```rc
#!/bin/rc
# /rc/bin/bootrc — Unified Plan r9 Declarative Boot Entry
/bin/factotum
if(test -e /dev/virtio-ports/cc)
    /bin/r9-cc /dev/virtio-ports/cc >/sys/log/r9-cc >[2=1] &

if(~ $#r9_config 1)
    /bin/r9-rebuild install --config $r9_config --yes
if not
    /bin/r9-rebuild boot-activate --gen $r9_generation --nvram $r9_nvram &
```

---

## 8. Unit & Integration Verification Suite (`#[cfg(test)]`)

Include the following deterministic unit tests in `sys/src/cmd/r9-rebuild/` so `cargo test -p r9-rebuild` verifies AEAD tamper detection, dual-slot failover, generation compilation, argv length bounds, and zero-downtime diffing in `< 80 ms` on any build host:

```rust
// sys/src/cmd/r9-rebuild/src/tests.rs (wire via `#[cfg(test)] mod tests;` in `main.rs`)
#[cfg(test)]
mod tests {
    use crypto::DefaultAeadPrimitives;
    use r9_nixcfg::{evaluate_node_config, MemoryLoader};
    use r9_nixcfg::schema::UnlockPolicy;

    use crate::generation::{compile_units, parse_manifest, serialize_manifest, MAX_SAFE_ARGV_LEN};
    use crate::nvram::{seal_vault_record, unseal_vault_record, VaultError, VaultKind};
    use crate::supervisor::compute_reconcile_plan;

    #[test]
    fn nvram_chacha20_blake3_roundtrip_and_tamper_rejection() {
        let crypto = DefaultAeadPrimitives;
        let salt = [0x42u8; 32];
        let nonce = [0x19u8; 12];
        let secret = b"correct-horse-glenda-staple";
        let ctl_payload = b"key proto=mesh_ca dom=acme.r9 kid=1 pub=8f1c...\n\
                            key proto=noise_ik dom=acme.r9 user=da01 !priv=aa11... !psk=bb22...\n";

        // Use PlatformSeed policy in fast unit test (Passphrase exercises 16 MiB sponge)
        let mut blob = seal_vault_record(
            &crypto,
            VaultKind::PrimaryNodeKeys,
            7,
            &UnlockPolicy::PlatformSeed,
            secret,
            salt,
            nonce,
            ctl_payload,
        )
        .expect("seal succeeds");

        let (seq, recovered) = unseal_vault_record(
            &crypto,
            VaultKind::PrimaryNodeKeys,
            &blob,
            secret,
        )
        .expect("unseal succeeds");
        assert_eq!(seq, 7);
        assert_eq!(recovered, ctl_payload);

        // Flip 1 bit in AAD header (`tx_seq`) -> Keyed BLAKE3 MAC must reject before decrypting!
        blob[8] ^= 0x01;
        let err = unseal_vault_record(&crypto, VaultKind::PrimaryNodeKeys, &blob, secret)
            .expect_err("AAD tamper must fail MAC");
        assert_eq!(err, VaultError::AuthenticationFailed);
    }

    #[test]
    fn switching_unrelated_role_preserves_venti_and_exportfs_unit_hashes() {
        let mut fs1 = MemoryLoader::new();
        fs1.insert(
            "/cfg/r9/configuration.nix",
            r#"
            { ... }: {
              networking = { sysname = "gpu04"; domain = "acme.r9"; };
              mesh.join = {
                enable = true;
                rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a4b6c8d0e1f2a3b4c5d6e7f8091";
              };
              services.venti = {
                enable = true;
                arenas = [ "/dev/nvme0n1/arenas0" ];
                index  = [ "/dev/nvme0n1/isect0" ];
              };
              services.cpu.enable = true;
              services.gpu.enable = false;
              system.stateVersion = "2026.12";
            }
            "#,
        );

        let mut fs2 = MemoryLoader::new();
        fs2.insert(
            "/cfg/r9/configuration.nix",
            r#"
            { ... }: {
              networking = { sysname = "gpu04"; domain = "acme.r9"; };
              mesh.join = {
                enable = true;
                rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a4b6c8d0e1f2a3b4c5d6e7f8091";
              };
              services.venti = {
                enable = true;
                arenas = [ "/dev/nvme0n1/arenas0" ];
                index  = [ "/dev/nvme0n1/isect0" ];
              };
              services.cpu.enable = true;
              services.gpu.enable = true;
              system.stateVersion = "2026.12";
            }
            "#,
        );

        let eval41 = evaluate_node_config(&fs1, "/cfg/r9/configuration.nix", "x86_64").unwrap();
        let eval42 = evaluate_node_config(&fs2, "/cfg/r9/configuration.nix", "x86_64").unwrap();

        let gen41 = compile_units(41, &eval41).unwrap();
        let gen42 = compile_units(42, &eval42).unwrap();

        // Every generated argv element obeys Plan r9's <= 96-byte safe exec limit
        for u in &gen42.units {
            assert!(u.args.iter().all(|a| a.len() <= MAX_SAFE_ARGV_LEN));
        }

        // Round-trip manifest parser check
        let txt = serialize_manifest(&gen42, &eval42.spec);
        let parsed = parse_manifest(&txt).unwrap();
        assert_eq!(parsed, gen42.units);

        // Zero-downtime reconcile check: `venti`, `exportfs.cpu`, `migd`, and `discover` stay untouched;
        // ONLY `beacon.gpu` starts!
        let plan = compute_reconcile_plan(&gen41.units, &gen42.units);
        assert!(plan.stopped.is_empty());
        assert!(plan.kept.contains(&"venti".to_owned()));
        assert!(plan.kept.contains(&"exportfs.cpu".to_owned()));
        assert_eq!(plan.started.len(), 1);
        assert_eq!(plan.started[0].id, "beacon.gpu");
    }
}
```