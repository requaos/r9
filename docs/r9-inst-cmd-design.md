# `sys/src/cmd/inst/` — Dual-Mode (`/dev/cons` TUI + `r9-gpui` Graphical) Configuration Synthesizer, Live `MeshBeaconV1` Discovery & SAS Pairing Wizard

* **Document ID:** `PLAN-NIXCFG-04`
* **Companion Trilogy Specs:**
  * `docs/r9-nixcfg-rebuild-plan.md` (`PLAN-NIXCFG-01` — Nix Option Schema & Activation Pipeline)
  * `docs/r9-nixcfg-crate-design.md` (`PLAN-NIXCFG-02` — `sys/src/lib/r9-nixcfg/` `rnix` Evaluator & Lossless CST Emitter)
  * `docs/r9-rebuild-cmd-design.md` (`PLAN-NIXCFG-03` — `sys/src/cmd/r9-rebuild/` `r9nvram` Vault, Generation Compiler & Supervisor)
* **Date:** 2026-12-09
* **Target Binary:** `sys/src/cmd/inst/` (compiles via `cargo xtask std --arch <x86-64|aarch64> --program inst` against `sys/src/libstd_r9/` $\rightarrow$ native static ELF64)
* **Safety & Dependency Contract:** `#![forbid(unsafe_code)]` at crate root (0 new `UNSAFE-AUDIT.md` entries), zero `libc`, zero C `tree-sitter` (uses `gpui-kit` pure-Rust `syntect` Nix syntax highlighting in GUI mode), and zero imperative system mutations—`inst` strictly synthesizes `/tmp/inst-stage/{hardware,configuration}.nix` and delegates realization to `/bin/r9-rebuild install`.

---

## 1. Architectural Philosophy: One State Machine, Two Native Frontends

On Plan r9, an installer ISO or PXE ramdisk boots across drastically different hardware environments:
* **Headless Server Racks & Cloud/ARM64 UART Consoles:** Only `#c` (`/dev/cons` + `/dev/consctl`) is attached over COM1 (`x86_64` `q35`) or PL011 (`aarch64` `virt` / Raspberry Pi).
* **Workstations, Terminals & Graphical VMs:** `#G` (`/dev/gpu` VirtIO-GPU Venus) and `#i` (`/dev/draw` + `/dev/mouse`) are active, capable of running `r9-gpui` + `gpui-kit` at 60–120 FPS.

Rather than maintaining two divergent installers—or forcing graphical users through a 1990s `rc` text script—`sys/src/cmd/inst/` separates **wizard domain logic (`WizardCore`)** from **presentation (`tui.rs` vs. `gui.rs`)**:

```text
                      ┌─────────────────────────────────────────┐
                      │         `sys/src/cmd/inst/main.rs`      │
                      │  Probes `#G` (/dev/gpu) & `/dev/draw`   │
                      │  (`--tui` forces raw `/dev/cons` mode)  │
                      └────────────────────┬────────────────────┘
                                           │
               ┌───────────────────────────┴───────────────────────────┐
               ▼ (UART / Serial / `--tui`)                             ▼ (`#G` Venus active)
┌──────────────────────────────┐                        ┌──────────────────────────────────┐
│  `tui.rs` (`/dev/cons` Raw)  │                        │  `gui.rs` (`r9-gpui` + `gpui-kit`│
│ • Holds `/dev/consctl`       │                        │ • `Application::with_platform`   │
│   `"rawon"` RAII guard       │                        │ • Step sidebar + Topology cards  │
│ • Decodes UTF-8 + Plan 9     │                        │ • Live `[ff02::9:9]!9999` table  │
│   arrow runes (`0xF000..`)   │                        │ • 8-hex BLAKE3 SAS badge         │
│ • Inline line-editor &       │                        │ • `gpui-kit` 200K-line rope      │
│   `r9-nixcfg` check loop     │                        │   editor (`syntect` `.nix` mode) │
└──────────────┬───────────────┘                        └─────────────────┬────────────────┘
               │                                                          │
               └───────────────────────────┬──────────────────────────────┘
                                           ▼
                      ┌─────────────────────────────────────────┐
                      │       `wizard.rs` (`WizardCore`)        │
                      │ • Pure deterministic `WizardStep` DAG   │
                      │ • Background `discovery.rs` listener    │
                      │   parsing 208B `MeshBeaconV1` frames    │
                      │ • `pairing.rs` X25519/Ed25519 SAS CSR   │
                      │ • Synthesizes `hardware.nix` +          │
                      │   `configuration.nix` via `r9-nixcfg`   │
                      │ • Spawns `/bin/r9-rebuild install`      │
                      └─────────────────────────────────────────┘
```

### Crucial Live-Edit Invariant (`Step 5: Review & Edit Nix`)
Up through Step 4 (Storage Layout), toggling checkboxes or radio buttons mutates `WizardDraft`, which regenerates clean `.nix` text via `r9_nixcfg::emit_configuration_nix`. Once the user enters **Step 5 (Live `.nix` Review & Edit)** and customizes the buffer (adding comments, extra `boot.kernelParams`, or shared `/n/dom/` imports):
1. If they later jump back to Step 3 to toggle a role (e.g., enabling `services.r9sl.enable`), `WizardCore` uses **`r9_nixcfg::patch_nix_attr_lossless`** on their customized buffer rather than overwriting it!
2. Before the **Commit & Install** button/action unlocks, `WizardCore` runs **`r9_nixcfg::evaluate_node_config`** against an in-memory `MemoryLoader` containing both `hardware.nix` and `configuration.nix`, displaying real-time green `OK (BLAKE3: ...)` status or exact `line:col` schema diagnostics right beneath the editor.

---

## 2. Crate Layout & `Cargo.toml`

```text
sys/src/cmd/inst/
├── Cargo.toml
└── src/
    ├── main.rs         # `#![forbid(unsafe_code)]`, `#G` vs `#c` auto-detector & CLI flags
    ├── probe.rs        # Hardware prober (`/dev/sd*`, `/net/ether*`, `#G`, `#V`, `#A`, RAM)
    ├── discovery.rs    # Passive `[ff02::9:9]!9999` / `239.9.9.9!9999` `MeshBeaconV1` listener
    ├── pairing.rs      # Zero-USB LAN SAS CSR exchange, `r9join://` token & `.r9csr` USB export
    ├── wizard.rs       # Shared `WizardCore` state machine, partition planner & `r9-rebuild` runner
    ├── tui.rs          # Raw `/dev/cons` + `/dev/consctl` ANSI/UTF-8 terminal frontend
    └── gui.rs          # `r9-gpui` + `gpui-kit` graphical wizard with live Nix code editor
```

```toml
# sys/src/cmd/inst/Cargo.toml
[package]
name = "inst"
version = "0.1.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "Dual-mode (/dev/cons TUI + r9-gpui) declarative Nix configuration synthesizer and installer for Plan r9"
license = "MIT OR Apache-2.0"

[features]
default = ["gpui-frontend"]
# Can be disabled for ultra-small (<1.5 MiB) UART-only recovery ramdisks
gpui-frontend = ["dep:r9-gpui", "dep:gpui", "dep:gpui-kit"]

[dependencies]
r9-nixcfg = { path = "../../lib/r9-nixcfg" }
crypto = { path = "../../../../crypto", default-features = false }
blake3 = { version = "1.5", default-features = false }

r9-gpui = { path = "../../lib/r9-gpui", optional = true }
gpui = { path = "../../../vendor/gpui-pre", default-features = false, optional = true }
gpui-kit = { path = "../../../vendor/gpui-kit", default-features = false, features = ["syntect-hl"], optional = true }
```

---

## 3. Hardware Prober & 8 KiB-Aligned Storage Planner (`src/probe.rs`)

`probe.rs` inspects Plan r9's synthetic device namespaces (`/dev/sd*`, `/net/ether*`, `/dev/gpu`, `/dev/vm`, `/dev/audio`, `/dev/cputype`, `/dev/swap`) using standard safe `std::fs` reads and computes deterministic, role-aware disk partition layouts aligned to **8,192-byte boundaries** (required by Venti BLAKE3 arenas and 4 KiB NVMe physical sectors) that emit directly into `/cfg/r9/hardware.nix`.

```rust
// sys/src/cmd/inst/src/probe.rs
#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbedDisk {
    pub dev_dir: String,   // e.g. "/dev/sdC0" or "/dev/nvme0n1"
    pub model: String,     // Parsed from `<dev_dir>/ctl` `inquiry` line
    pub total_bytes: u64,  // Parsed from `<dev_dir>/ctl` `geometry <sectors> <secsize>`
    pub sector_size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbedNic {
    pub name: String,      // e.g. "ether0"
    pub mac: String,       // Read from `/net/ether0/addr`
    pub link_up: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardwareInventory {
    pub arch: String,          // "x86_64" or "aarch64"
    pub cpu_cores: u32,
    pub total_ram_mib: u64,
    pub has_venus_gpu: bool,   // `/dev/gpu/clone` (#G) present
    pub has_draw: bool,        // `/dev/draw/new` (#i) present
    pub has_vmm: bool,         // `/dev/vm/clone` (#V) present
    pub has_audio: bool,       // `/dev/audio` (#A) present
    pub disks: Vec<ProbedDisk>,
    pub nics: Vec<ProbedNic>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedPartition {
    pub name: &'static str,    // "9fat", "r9nvram", "swap", "isect0", "arenas0", "fossil"
    pub start_byte: u64,       // Always multiple of 8192
    pub size_bytes: u64,       // Always multiple of 8192
}

const ALIGN_8K: u64 = 8192;
const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

pub fn probe_system_hardware() -> HardwareInventory {
    let arch = fs::read_to_string("/dev/cputype")
        .ok()
        .map(|s| {
            if s.contains("arm64") || s.contains("aarch64") {
                "aarch64".to_owned()
            } else {
                "x86_64".to_owned()
            }
        })
        .unwrap_or_else(|| {
            if cfg!(target_arch = "aarch64") {
                "aarch64".to_owned()
            } else {
                "x86_64".to_owned()
            }
        });

    let total_ram_mib = parse_ram_mib_from_swap().unwrap_or(4096);
    let cpu_cores = count_sysstat_cores().max(1);

    let has_venus_gpu = Path::new("/dev/gpu/clone").exists() || Path::new("/dev/gpu").exists();
    let has_draw = Path::new("/dev/draw/new").exists();
    let has_vmm = Path::new("/dev/vm/clone").exists() || Path::new("/dev/vm").exists();
    let has_audio = Path::new("/dev/audio").exists();

    let disks = scan_plan9_disks();
    let nics = scan_plan9_nics();

    HardwareInventory {
        arch,
        cpu_cores,
        total_ram_mib,
        has_venus_gpu,
        has_draw,
        has_vmm,
        has_audio,
        disks,
        nics,
    }
}

/// Computes an 8 KiB-aligned partition plan tailored to the selected service roles:
/// - `9fat`: 128 MiB (kernel + `plan9.ini` rollback stanzas)
/// - `r9nvram`: 4 MiB (dual-slot A/B ChaCha20-BLAKE3 vault)
/// - `swap`: min(RAM / 2, 8 GiB)
/// - If `want_venti && want_fossil`: 65% `arenas0`, 4% `isect0` (>= 5.8% of arenas), remainder `fossil`
/// - If `want_venti && !want_fossil`: 94% `arenas0`, 6% `isect0`
/// - If `!want_venti`: remainder `fossil` (even for Seed DA `/n/dom` registry persistence)
pub fn plan_disk_partitions(
    disk: &ProbedDisk,
    want_venti: bool,
    want_fossil: bool,
) -> Vec<PlannedPartition> {
    let mut cursor = ALIGN_8K; // Leave LBA 0 MBR/GPT header untouched
    let usable_end = align_down(disk.total_bytes, ALIGN_8K);
    let mut parts = Vec::new();

    let mut alloc_fixed = |name: &'static str, requested: u64| {
        let avail = usable_end.saturating_sub(cursor);
        let sz = align_down(requested.min(avail), ALIGN_8K);
        if sz >= ALIGN_8K {
            parts.push(PlannedPartition {
                name,
                start_byte: cursor,
                size_bytes: sz,
            });
            cursor += sz;
        }
    };

    alloc_fixed("9fat", 128 * MIB);
    alloc_fixed("r9nvram", 4 * MIB);

    // Only allocate swap if disk is >= 8 GiB
    if disk.total_bytes >= 8 * GIB {
        alloc_fixed("swap", 2 * GIB);
    }

    let remaining = usable_end.saturating_sub(cursor);
    if remaining < 64 * MIB {
        return parts;
    }

    if want_venti && want_fossil {
        let arenas_sz = align_down((remaining * 65) / 100, ALIGN_8K);
        // Schema invariant requires `index >= 0.05 * arenas` -> allocate 6% of arenas!
        let isect_sz = align_down(((arenas_sz * 6) / 100).max(64 * MIB), ALIGN_8K);
        alloc_fixed("isect0", isect_sz);
        alloc_fixed("arenas0", arenas_sz);
        let fossil_rem = usable_end.saturating_sub(cursor);
        alloc_fixed("fossil", fossil_rem);
    } else if want_venti {
        let isect_sz = align_down((remaining * 6) / 100, ALIGN_8K);
        alloc_fixed("isect0", isect_sz);
        let arenas_rem = usable_end.saturating_sub(cursor);
        alloc_fixed("arenas0", arenas_rem);
    } else {
        // Seed DA (`da01`) or Fossil-only node gets remaining space for `/n/dom` or mutable buffer
        alloc_fixed("fossil", remaining);
    }

    parts
}

/// Emits deterministic `/cfg/r9/hardware.nix` capturing disk geometry, NIC MAC pins, and Venti/Fossil paths.
pub fn emit_hardware_nix(
    inv: &HardwareInventory,
    selected_disk: Option<&ProbedDisk>,
    partitions: &[PlannedPartition],
    ephemeral_diskless: bool,
) -> String {
    let mut out = String::with_capacity(1536);
    out.push_str(&format!(
        "# /cfg/r9/hardware.nix — Auto-synthesized by Plan r9 `inst`\n\
         # Probed: arch={}, cores={}, ram={} MiB, #G={}, #V={}, #A={}\n\
         {{ config, lib, ... }}:\n{{\n",
        inv.arch,
        inv.cpu_cores,
        inv.total_ram_mib,
        inv.has_venus_gpu,
        inv.has_vmm,
        inv.has_audio
    ));

    out.push_str(&format!("  system.arch = \"{}\";\n\n", inv.arch));

    if ephemeral_diskless || selected_disk.is_none() {
        out.push_str("  boot.nvram.partition = \"ram-ephemeral\";\n");
    } else if let Some(disk) = selected_disk {
        let dev = &disk.dev_dir;
        out.push_str(&format!("  # Target storage device: {} ({})\n", dev, disk.model));
        for p in partitions {
            match p.name {
                "9fat" => out.push_str(&format!("  boot.loader.partition = \"{dev}/9fat\";\n")),
                "r9nvram" => out.push_str(&format!("  boot.nvram.partition = \"{dev}/r9nvram\";\n")),
                "swap" => out.push_str(&format!("  boot.swap.partition = \"{dev}/swap\";\n")),
                _ => {}
            }
        }
        out.push_str(&format!("\n  boot.disks.devices.\"{dev}\" = {{\n"));
        for p in partitions {
            out.push_str(&format!(
                "    {:<8} = {{ startByte = {}; sizeBytes = {}; }};\n",
                p.name, p.start_byte, p.size_bytes
            ));
        }
        out.push_str("  };\n");
    }

    if !inv.nics.is_empty() {
        out.push_str("\n  networking.interfaces = {\n");
        for nic in &inv.nics {
            out.push_str(&format!(
                "    {} = {{ mac = \"{}\"; ipv4 = lib.mkDefault \"dhcp\"; }};\n",
                nic.name, nic.mac
            ));
        }
        out.push_str("  };\n");
    }

    out.push_str("}\n");
    out
}

#[inline]
const fn align_down(val: u64, align: u64) -> u64 {
    (val / align) * align
}

fn scan_plan9_disks() -> Vec<ProbedDisk> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/dev") else {
        return out;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("sd") || name.starts_with("nvme")) {
            continue;
        }
        let dev_dir = format!("/dev/{name}");
        let ctl_path = format!("{dev_dir}/ctl");
        let Ok(ctl_txt) = fs::read_to_string(&ctl_path) else {
            continue;
        };
        let mut model = String::from("VirtIO/NVMe Block Device");
        let mut sectors = 0u64;
        let mut secsize = 512u64;

        for line in ctl_txt.lines() {
            if let Some(inq) = line.strip_prefix("inquiry ") {
                model = inq.trim().to_owned();
            } else if let Some(geom) = line.strip_prefix("geometry ") {
                let mut toks = geom.split_whitespace();
                if let Some(s) = toks.next().and_then(|v| v.parse::<u64>().ok()) {
                    sectors = s;
                }
                if let Some(bs) = toks.next().and_then(|v| v.parse::<u64>().ok()) {
                    secsize = bs.max(512);
                }
            }
        }
        if sectors > 0 {
            out.push(ProbedDisk {
                dev_dir,
                model,
                total_bytes: sectors.saturating_mul(secsize),
                sector_size: secsize,
            });
        }
    }
    out
}

fn scan_plan9_nics() -> Vec<ProbedNic> {
    let mut out = Vec::new();
    for idx in 0..8 {
        let name = format!("ether{idx}");
        let addr_path = format!("/net/{name}/addr");
        if let Ok(mac_raw) = fs::read_to_string(&addr_path) {
            let stats_txt = fs::read_to_string(format!("/net/{name}/ifstats")).unwrap_or_default();
            let link_up = !stats_txt.contains("link: 0");
            out.push(ProbedNic {
                name,
                mac: mac_raw.trim().to_owned(),
                link_up,
            });
        }
    }
    out
}

fn parse_ram_mib_from_swap() -> Option<u64> {
    // Plan 9 `/dev/swap` line 1: `<user_bytes> memory` or `<used>/<total> pages`
    let txt = fs::read_to_string("/dev/swap").ok()?;
    let first_num = txt.split_whitespace().next()?.split('/').next_back()?;
    let val = first_num.parse::<u64>().ok()?;
    if txt.contains("memory") && val > 1024 * 1024 {
        Some(val / MIB)
    } else {
        Some((val * 4096) / MIB)
    }
}

fn count_sysstat_cores() -> u32 {
    fs::read_to_string("/dev/sysstat")
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count() as u32)
        .unwrap_or(1)
}
```

---

## 4. Passive `MeshBeaconV1` LAN Discovery Listener (`src/discovery.rs`)

During Step 1 (Welcome) and Step 2 (Mesh Join), `inst` runs a background thread listening on `[ff02::9:9]!9999` / `239.9.9.9!9999` via Plan 9's `/net/udp/clone` interface. It parses exact **208-byte `MeshBeaconV1`** frames (magic `*b"R9MSH1"`, offsets `0..208`) in 100% safe byte-slice arithmetic—with **zero `#[repr(C, packed)]` raw pointer casts**—so an operator joining a domain immediately sees live domain authorities (`dom:authority`), Venti servers (`venti:main`), and Fossil roots (`fossil:main`) broadcasting on the wire!

> **Trust Model Note:** Prior to pairing, an unjoined installer node does not yet hold `acme.r9`'s `ca_pub`, so `discovery.rs` labels passive beacons as **`[UNVERIFIED LAN HINT]`** and uses them strictly to pre-fill `da01`'s IP/port endpoint—relying on Step 2's **out-of-band 8-hex BLAKE3 SAS comparison** (or `r9join://` `#ca=` pin) to establish cryptographic root trust.

```rust
// sys/src/cmd/inst/src/discovery.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub const MESH_BEACON_MAGIC: [u8; 6] = *b"R9MSH1";
pub const MESH_BEACON_LEN: usize = 208;
/// Plan 9 `/net/udp/<n>/data` in `headers` mode prepends a 52-byte address header.
pub const PLAN9_UDP_HDR_LEN: usize = 52;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeardBeacon {
    pub node_id_hex: String,     // 32-hex-char 16B `NodeId`
    pub domain_hash_hex: String, // 32-hex-char 16B `domain_hash`
    pub res_class: String,       // e.g. "dom", "venti", "fossil", "gpu"
    pub res_instance: String,    // e.g. "authority", "main", "compute"
    pub dial_endpoint: String,   // e.g. "10.20.0.2:564" or "[fe80::1]:564"
    pub port: u16,
    pub cert_serial: u32,
    pub beacon_epoch: u16,
    pub last_nonce: u64,
    pub last_seen_secs_ago: u64,
}

#[derive(Clone, Default)]
pub struct DiscoveryTable {
    inner: Arc<Mutex<BTreeMap<String, (HeardBeacon, Instant)>>>,
}

impl DiscoveryTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Spawns a non-blocking background listener on `[ff02::9:9]!9999` (falling back to `239.9.9.9!9999`).
    pub fn spawn_background_listener(&self) {
        let table = self.clone();
        thread::spawn(move || {
            let Some(mut data_file) = bind_plan9_multicast_udp("[ff02::9:9]!9999")
                .or_else(|| bind_plan9_multicast_udp("239.9.9.9!9999"))
            else {
                return;
            };

            let mut buf = [0u8; 512];
            while let Ok(n) = data_file.read(&mut buf) {
                let frame_slice = if n >= PLAN9_UDP_HDR_LEN + MESH_BEACON_LEN
                    && &buf[PLAN9_UDP_HDR_LEN..PLAN9_UDP_HDR_LEN + 6] == MESH_BEACON_MAGIC.as_slice()
                {
                    &buf[PLAN9_UDP_HDR_LEN..PLAN9_UDP_HDR_LEN + MESH_BEACON_LEN]
                } else if n >= MESH_BEACON_LEN && &buf[0..6] == MESH_BEACON_MAGIC.as_slice() {
                    &buf[0..MESH_BEACON_LEN]
                } else {
                    continue;
                };

                if let Some(parsed) = parse_mesh_beacon_v1(frame_slice) {
                    let key = format!(
                        "{}:{}:{}",
                        parsed.node_id_hex, parsed.res_class, parsed.res_instance
                    );
                    if let Ok(mut guard) = table.inner.lock() {
                        // Enforce monotonic anti-replay nonce per `(node_id, class, instance)`
                        let accept = guard
                            .get(&key)
                            .map_or(true, |(prev, _)| parsed.last_nonce > prev.last_nonce);
                        if accept {
                            guard.insert(key, (parsed, Instant::now()));
                        }
                    }
                }
            }
        });
    }

    pub fn snapshot(&self) -> Vec<HeardBeacon> {
        let now = Instant::now();
        let Ok(guard) = self.inner.lock() else {
            return Vec::new();
        };
        guard
            .values()
            .filter_map(|(b, ts)| {
                let age = now.saturating_duration_since(*ts);
                if age > Duration::from_secs(60) {
                    return None;
                }
                let mut copy = b.clone();
                copy.last_seen_secs_ago = age.as_secs();
                Some(copy)
            })
            .collect()
    }

    pub fn has_live_venti(&self) -> bool {
        self.snapshot().iter().any(|b| b.res_class == "venti")
    }
}

/// Safe, zero-`unsafe` decoder for the 208-byte `MeshBeaconV1` wire frame.
pub fn parse_mesh_beacon_v1(raw: &[u8]) -> Option<HeardBeacon> {
    if raw.len() < MESH_BEACON_LEN || raw[0..6] != MESH_BEACON_MAGIC {
        return None;
    }
    let version = u16::from_le_bytes([raw[6], raw[7]]);
    if version != 1 {
        return None;
    }
    let beacon_epoch = u16::from_le_bytes([raw[8], raw[9]]);
    let nonce = u64::from_le_bytes(raw[10..18].try_into().ok()?);

    let node_id_hex = hex_encode(&raw[18..34]);
    let domain_hash_hex = hex_encode(&raw[34..50]);
    let res_class = parse_fixed_cstr(&raw[50..66]);
    let res_instance = parse_fixed_cstr(&raw[66..82]);
    let cert_serial = u32::from_le_bytes(raw[90..94].try_into().ok()?);

    let net_addr = &raw[98..114];
    let port = u16::from_le_bytes([raw[114], raw[115]]);
    let addr_family = raw[116];

    let dial_endpoint = format_net_addr(net_addr, addr_family, port);

    Some(HeardBeacon {
        node_id_hex,
        domain_hash_hex,
        res_class,
        res_instance,
        dial_endpoint,
        port,
        cert_serial,
        beacon_epoch,
        last_nonce: nonce,
        last_seen_secs_ago: 0,
    })
}

fn bind_plan9_multicast_udp(endpoint: &str) -> Option<File> {
    let mut clone = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/net/udp/clone")
        .ok()?;
    let mut conv_buf = [0u8; 24];
    let n = clone.read(&mut conv_buf).ok()?;
    let conv_id = std::str::from_utf8(&conv_buf[..n]).ok()?.trim();

    let ctl_path = format!("/net/udp/{conv_id}/ctl");
    let mut ctl = OpenOptions::new().write(true).open(&ctl_path).ok()?;
    ctl.write_all(format!("announce {endpoint}\n").as_bytes()).ok()?;
    let _ = ctl.write_all(b"headers\n");

    File::open(format!("/net/udp/{conv_id}/data")).ok()
}

fn parse_fixed_cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

fn format_net_addr(addr16: &[u8], family: u8, port: u16) -> String {
    if family == 4 || addr16[0..12] == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff] {
        format!(
            "{}.{}.{}.{}:{}",
            addr16[12], addr16[13], addr16[14], addr16[15], port
        )
    } else {
        let mut segs = [0u16; 8];
        for (i, seg) in segs.iter_mut().enumerate() {
            *seg = u16::from_be_bytes([addr16[2 * i], addr16[2 * i + 1]]);
        }
        format!(
            "[{:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}]:{}",
            segs[0], segs[1], segs[2], segs[3], segs[4], segs[5], segs[6], segs[7], port
        )
    }
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
```

---

## 5. SAS Pairing Protocol, `r9join://` URI Parser & Air-Gapped `.r9csr` (`src/pairing.rs`)

When the operator selects **Scenario 2 (Join Existing Domain)**, `pairing.rs` generates the joining node's local X25519 static keypair and Ed25519 beacon-signing keypair inside `ScrubBytes<[u8; 32]>` (hardened with `/proc/self/ctl` `noswap` + `private`). Private keys **never** leave RAM and **never** enter `.nix` files.

### 5.1 Deterministic 8-Hex + 4-Word BLAKE3 SAS Derivation
During **Interactive LAN SAS Pairing**, `inst` connects to `da01`'s enrollment port (`tcp!<da_host>!17038`), sends a 128-byte `R9CSR1` frame containing `(sysname, requested_groups, static_x25519_pub, beacon_ed25519_pub)`, and receives `da01`'s candidate `(domain_name, root_ca_pub)`. Both `inst` and `da01` (`domctl pending`) independently compute:

$$\text{SAS} = \text{BLAKE3}_{\text{derive\_key}}\bigl(\texttt{"r9 mesh sas v1"},\ \text{domain\_hash}_{16} \parallel \text{root\_ca\_pub}_{32} \parallel \text{node\_x25519\_pub}_{32} \parallel \text{node\_ed25519\_pub}_{32}\bigr)[0..4]$$

rendered identically on both screens as e.g. **`7f3a-9c12` (`ARCANE-FALCON-QUARTZ-VENTI`)**. Once the admin runs `domctl approve 7f3a-9c12` on `da01`, `da01` streams back the `.r9join` bundle (`self.cert` + `da01.cert` + ChaCha20-BLAKE3 sealed cluster `!psk` encrypted under ephemeral X25519 ECDH to `node_x25519_pub`), and `inst` automatically populates `mesh.join.rootCaPub` and stages `/tmp/inst-stage/approved.r9join` for `r9-rebuild install`!

```rust
// sys/src/cmd/inst/src/pairing.rs
#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};

use crypto::cert::hash_auth_domain;
use crypto::DefaultAeadPrimitives;
use crypto::lane::ScrubBytes;

use crate::discovery::hex_encode;

/// 32-word phonetic table (5 bits/word) giving crisp Plan 9-themed 4-word SAS mnemonics alongside 8-hex.
const SAS_WORDS: [&str; 32] = [
    "ACME", "ARENA", "ATLAS", "BEACON", "BLAKE", "CAP", "CERT", "CHORD",
    "EPOCH", "FACT", "FID", "FOSSIL", "GLENDA", "GPU", "LEASE", "MESH",
    "MOUNT", "NOISE", "NVRAM", "PIPE", "PLUMB", "QUARTZ", "RIO", "ROAR",
    "RUNE", "SCORE", "SLAB", "SNARF", "STREAM", "VAULT", "VENTI", "VENUS",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SasFingerprint {
    pub hex_code: String,   // e.g. "7f3a-9c12"
    pub word_code: String,  // e.g. "SNARF-FOSSIL-QUARTZ-CHORD"
}

/// Holds freshly minted node private keys in `noswap` RAM until `r9-rebuild install` seals `r9nvram`.
pub struct EphemeralJoinIdentity {
    pub x25519_priv: ScrubBytes<[u8; 32]>,
    pub x25519_pub: [u8; 32],
    pub ed25519_priv: ScrubBytes<[u8; 32]>,
    pub ed25519_pub: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedJoinUri {
    pub domain: String,
    pub authority_endpoint: String,
    pub root_ca_pub_hex: String,
    pub hmac_token_hex: String,
}

/// Computes the deterministic out-of-band Short Authentication String matching `domctl pending`.
pub fn compute_sas_fingerprint(
    domain: &str,
    root_ca_pub: &[u8; 32],
    node_x25519_pub: &[u8; 32],
    node_ed25519_pub: &[u8; 32],
) -> SasFingerprint {
    let crypto = DefaultAeadPrimitives;
    let dom_hash = hash_auth_domain(&crypto, domain);

    let mut h = blake3::Hasher::new_derive_key("r9 mesh sas v1");
    h.update(&dom_hash);
    h.update(root_ca_pub);
    h.update(node_x25519_pub);
    h.update(node_ed25519_pub);
    let digest = h.finalize();
    let b = digest.as_bytes();

    let hex_code = format!("{:02x}{:02x}-{:02x}{:02x}", b[0], b[1], b[2], b[3]);
    let w0 = SAS_WORDS[(b[0] & 0x1f) as usize];
    let w1 = SAS_WORDS[(b[1] & 0x1f) as usize];
    let w2 = SAS_WORDS[(b[2] & 0x1f) as usize];
    let w3 = SAS_WORDS[(b[3] & 0x1f) as usize];

    SasFingerprint {
        hex_code,
        word_code: format!("{w0}-{w1}-{w2}-{w3}"),
    }
}

/// Parses `r9join://acme.r9@10.20.0.2:564#ca=<64-hex>&tok=<64-hex>` tokens created by `domctl token-create`.
pub fn parse_r9join_uri(uri: &str) -> Result<ParsedJoinUri, String> {
    let rest = uri
        .trim()
        .strip_prefix("r9join://")
        .ok_or_else(|| "URI must start with 'r9join://'".to_owned())?;

    let (target_part, frag_part) = rest
        .split_once('#')
        .ok_or_else(|| "r9join URI missing '#ca=...&tok=...' fragment".to_owned())?;
    let (domain, authority_endpoint) = target_part
        .split_once('@')
        .ok_or_else(|| "r9join URI missing '<domain>@<ip:port>'".to_owned())?;

    if domain.is_empty() || authority_endpoint.is_empty() {
        return Err("r9join URI has empty domain or endpoint".to_owned());
    }

    let mut ca_hex = None;
    let mut tok_hex = None;
    for kv in frag_part.split('&') {
        if let Some(v) = kv.strip_prefix("ca=") {
            ca_hex = Some(v.to_owned());
        } else if let Some(v) = kv.strip_prefix("tok=") {
            tok_hex = Some(v.to_owned());
        }
    }

    let root_ca_pub_hex =
        ca_hex.ok_or_else(|| "r9join URI missing 'ca=<64-hex>' pin".to_owned())?;
    if root_ca_pub_hex.len() != 64 || !root_ca_pub_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("r9join 'ca' pin must be 64 hex chars".to_owned());
    }
    let hmac_token_hex =
        tok_hex.ok_or_else(|| "r9join URI missing 'tok=<hex>' HMAC token".to_owned())?;
    if hmac_token_hex.is_empty() {
        return Err("r9join 'tok' cannot be empty".to_owned());
    }

    Ok(ParsedJoinUri {
        domain: domain.to_owned(),
        authority_endpoint: authority_endpoint.to_owned(),
        root_ca_pub_hex,
        hmac_token_hex,
    })
}

/// Writes an air-gapped `.r9csr` request file (public keys + requested role groups only!) to USB/staging.
pub fn write_offline_csr_file(
    out_path: &str,
    sysname: &str,
    domain: &str,
    requested_groups: &[String],
    x25519_pub: &[u8; 32],
    ed25519_pub: &[u8; 32],
) -> Result<SasFingerprint, String> {
    let zero_ca = [0u8; 32];
    let sas = compute_sas_fingerprint(domain, &zero_ca, x25519_pub, ed25519_pub);
    let body = format!(
        "R9CSR1\n\
         sysname={sysname}\n\
         domain={domain}\n\
         groups={}\n\
         x25519_pub={}\n\
         ed25519_pub={}\n\
         csr_fingerprint={}\n",
        requested_groups.join(","),
        hex_encode(x25519_pub),
        hex_encode(ed25519_pub),
        sas.hex_code
    );
    fs::write(out_path, body).map_err(|e| format!("write {out_path}: {e}"))?;
    Ok(sas)
}

/// Dials `da01` over Plan 9 `/net/tcp/clone` (`port 17038`) to initiate live SAS pairing:
/// Step A (`initiate_lan_sas_handshake`): sends `R9CSR1` and returns `(SasFingerprint, candidate_root_ca_hex, tcp_data_fd)`
/// so the UI can render the 8-hex code while waiting for the admin to run `domctl approve <sas>` on `da01`.
pub fn initiate_lan_sas_handshake(
    da_host_port: &str,
    sysname: &str,
    domain: &str,
    requested_groups: &[String],
    x25519_pub: &[u8; 32],
    ed25519_pub: &[u8; 32],
) -> Result<(SasFingerprint, String, std::fs::File), String> {
    let host_only = da_host_port
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(da_host_port);
    let mut tcp = dial_plan9_tcp(&format!("{host_only}!17038"))?;

    let req = format!(
        "CSR v=1 sysname={} domain={} groups={} x25519={} ed25519={}\n",
        sysname,
        domain,
        requested_groups.join(","),
        hex_encode(x25519_pub),
        hex_encode(ed25519_pub)
    );
    tcp.write_all(req.as_bytes())
        .map_err(|e| format!("send CSR: {e}"))?;
    tcp.flush().map_err(|e| e.to_string())?;

    // Read `HELLO ca_pub=<64-hex>` banner from `da01`
    let mut reader = BufReader::new(tcp.try_clone().map_err(|e| e.to_string())?);
    let mut banner = String::new();
    reader
        .read_line(&mut banner)
        .map_err(|e| format!("read da01 banner: {e}"))?;

    let ca_hex = banner
        .split_whitespace()
        .find_map(|t| t.strip_prefix("ca_pub="))
        .ok_or_else(|| format!("unexpected da01 pairing banner: {}", banner.trim()))?
        .to_owned();

    let ca_bytes = decode_hex_32(&ca_hex)?;
    let sas = compute_sas_fingerprint(domain, &ca_bytes, x25519_pub, ed25519_pub);
    Ok((sas, ca_hex, tcp))
}

/// Blocks on an active SAS TCP stream until `domctl approve` delivers `BUNDLE <hex>` and saves it
/// to `/tmp/inst-stage/approved.r9join`.
pub fn await_lan_sas_approval(tcp: std::fs::File, out_bundle_path: &str) -> Result<(), String> {
    let mut reader = BufReader::new(tcp);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("await approval: {e}"))?;
    if let Some(bundle_hex) = line.trim().strip_prefix("APPROVED ") {
        fs::write(out_bundle_path, format!("{bundle_hex}\n"))
            .map_err(|e| format!("stage {out_bundle_path}: {e}"))?;
        Ok(())
    } else {
        Err(format!("pairing rejected by authority: {}", line.trim()))
    }
}

fn dial_plan9_tcp(addr_bang_port: &str) -> Result<std::fs::File, String> {
    let mut clone = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/net/tcp/clone")
        .map_err(|e| format!("open /net/tcp/clone: {e}"))?;
    let mut buf = [0u8; 24];
    let n = clone.read(&mut buf).map_err(|e| e.to_string())?;
    let conv = std::str::from_utf8(&buf[..n])
        .map_err(|e| e.to_string())?
        .trim();

    let mut ctl = OpenOptions::new()
        .write(true)
        .open(format!("/net/tcp/{conv}/ctl"))
        .map_err(|e| e.to_string())?;
    ctl.write_all(format!("connect {addr_bang_port}\n").as_bytes())
        .map_err(|e| format!("connect {addr_bang_port}: {e}"))?;

    OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!("/net/tcp/{conv}/data"))
        .map_err(|e| e.to_string())
}

pub fn decode_hex_32(hex: &str) -> Result<[u8; 32], String> {
    if hex.len() != 64 {
        return Err(format!("expected 64 hex chars, got {}", hex.len()));
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)
            .map_err(|_| "invalid hex digit".to_owned())?;
    }
    Ok(out)
}
```

---

## 6. Shared Wizard State Machine & Lossless Nix Sync (`src/wizard.rs`)

`WizardCore` drives both frontends through the 6-step deterministic DAG:

1. **`Step 1: Topology`** — Choose **1A (`CompanySeed`)**, **1B (`Standalone`)**, or **2 (`JoinExisting`)** while viewing live `[ff02::9:9]!9999` beacons.
2. **`Step 2: IdentityAndTrust`** — Set `sysname`, `domain`, passphrase policy, or execute Scenario 2 SAS / `r9join://` / `.r9join` enrollment.
3. **`Step 3: ServiceRoles`** — Toggle composable service roles (`venti`, `fossil`, `cpu`, `gpu`, `desktop`, `audio`, `r9sl`, `dmz.*`) with live hardware & mesh Venti dependency warnings.
4. **`Step 4: StoragePlan`** — Pick target disk (or `ram-ephemeral` diskless mode for pure `cpu`/`gpu` workers) and inspect the 8 KiB-aligned partition breakdown.
5. **`Step 5: ReviewAndEditNix`** — Inspect and freely hand-edit `/cfg/r9/configuration.nix` and `/cfg/r9/hardware.nix`, validated live on every edit via `r9_nixcfg::evaluate_node_config` (`MemoryLoader`).
6. **`Step 6: CommitInstall`** — Stages `/tmp/inst-stage/{hardware,configuration}.nix`, invokes `/bin/r9-rebuild install --config /tmp/inst-stage/configuration.nix --yes`, streams line-by-line progress, and triggers clean reboot.

```rust
// sys/src/cmd/inst/src/wizard.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use r9_nixcfg::schema::{
    Arch, AudioRole, AuthorityMode, AuthoritySpec, CpuRole, DesktopRole, DmzRoles,
    EnrollmentMethod, FossilRole, GpuRole, JoinSpec, NodeSpec, R9SlRole, ServiceRoles,
    UnlockPolicy, VentiRole,
};
use r9_nixcfg::{
    emit_configuration_nix, evaluate_node_config, patch_nix_attr_lossless, EvaluatedGeneration,
    MemoryLoader, NixValue,
};

use crate::discovery::{DiscoveryTable, HeardBeacon};
use crate::pairing::parse_r9join_uri;
use crate::probe::{
    emit_hardware_nix, plan_disk_partitions, HardwareInventory, PlannedPartition, ProbedDisk,
};

pub const STAGE_DIR: &str = "/tmp/inst-stage";

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WizardStep {
    Topology = 1,
    IdentityAndTrust = 2,
    ServiceRoles = 3,
    StoragePlan = 4,
    ReviewAndEditNix = 5,
    CommitInstall = 6,
}

impl WizardStep {
    pub fn title(self) -> &'static str {
        match self {
            Self::Topology => "1. Topology Mode",
            Self::IdentityAndTrust => "2. Identity & Trust",
            Self::ServiceRoles => "3. Service Roles",
            Self::StoragePlan => "4. Storage Layout",
            Self::ReviewAndEditNix => "5. Review & Edit .nix",
            Self::CommitInstall => "6. Commit & Install",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Topology => Self::IdentityAndTrust,
            Self::IdentityAndTrust => Self::ServiceRoles,
            Self::ServiceRoles => Self::StoragePlan,
            Self::StoragePlan => Self::ReviewAndEditNix,
            Self::ReviewAndEditNix => Self::CommitInstall,
            Self::CommitInstall => Self::CommitInstall,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Topology | Self::IdentityAndTrust => Self::Topology,
            Self::ServiceRoles => Self::IdentityAndTrust,
            Self::StoragePlan => Self::ServiceRoles,
            Self::ReviewAndEditNix => Self::StoragePlan,
            Self::CommitInstall => Self::ReviewAndEditNix,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TopologyChoice {
    CompanySeedDa,      // Scenario 1A
    StandaloneFullNode, // Scenario 1B
    JoinExistingDomain, // Scenario 2
}

#[derive(Clone, Debug)]
pub struct RoleToggles {
    pub venti: bool,
    pub fossil: bool,
    pub cpu: bool,
    pub gpu: bool,
    pub desktop: bool,
    pub audio_export: bool,
    pub r9sl: bool,
    pub dmz_web: bool,
    pub dmz_enroll: bool,
    pub dmz_edge: bool,
}

pub struct WizardCore {
    pub step: WizardStep,
    pub hw: HardwareInventory,
    pub discovery: DiscoveryTable,

    // User selections across Steps 1..4
    pub topology: TopologyChoice,
    pub sysname: String,
    pub domain: String,
    pub unlock_policy: UnlockPolicy,
    pub root_ca_pub_hex: Option<String>,
    pub join_endpoints: Vec<String>,
    pub join_method: EnrollmentMethod,
    pub join_token_uri_input: String,
    pub requested_groups: Vec<String>,
    pub roles: RoleToggles,
    pub selected_disk_idx: Option<usize>,
    pub ephemeral_diskless: bool,

    // Live `.nix` buffers & lossless user-customization tracking (Step 5)
    pub hardware_nix_buf: String,
    pub config_nix_buf: String,
    pub user_customized_nix: bool,
    pub last_validation: Result<String, String>, // Ok(blake3_hex) or Err(span_diagnostic)
}

impl WizardCore {
    pub fn new(hw: HardwareInventory, discovery: DiscoveryTable) -> Self {
        let default_disk = if hw.disks.is_empty() { None } else { Some(0) };
        let mut core = Self {
            step: WizardStep::Topology,
            hw,
            discovery,
            topology: TopologyChoice::StandaloneFullNode,
            sysname: "glenda-node".to_owned(),
            domain: "glenda.r9".to_owned(),
            unlock_policy: UnlockPolicy::Passphrase,
            root_ca_pub_hex: None,
            join_endpoints: vec!["ff02::9:9!9999".to_owned()],
            join_method: EnrollmentMethod::InteractiveSas,
            join_token_uri_input: String::new(),
            requested_groups: vec!["compute".to_owned()],
            roles: RoleToggles {
                venti: true,
                fossil: true,
                cpu: true,
                gpu: false,
                desktop: true,
                audio_export: false,
                r9sl: false,
                dmz_web: false,
                dmz_enroll: false,
                dmz_edge: false,
            },
            selected_disk_idx: default_disk,
            ephemeral_diskless: default_disk.is_none(),
            hardware_nix_buf: String::new(),
            config_nix_buf: String::new(),
            user_customized_nix: false,
            last_validation: Err("not yet evaluated".to_owned()),
        };
        core.apply_topology_preset(TopologyChoice::StandaloneFullNode);
        core.regenerate_or_patch_nix();
        core
    }

    /// Applies role, `sysname`, and unlock-policy defaults when switching between Scenarios 1A, 1B, and 2.
    pub fn apply_topology_preset(&mut self, choice: TopologyChoice) {
        self.topology = choice;
        match choice {
            TopologyChoice::CompanySeedDa => {
                self.sysname = "da01".to_owned();
                self.domain = "acme.r9".to_owned();
                self.unlock_policy = UnlockPolicy::DualOperator;
                self.ephemeral_diskless = false;
                self.roles = RoleToggles {
                    venti: false,
                    fossil: false,
                    cpu: false,
                    gpu: false,
                    desktop: false,
                    audio_export: false,
                    r9sl: false,
                    dmz_web: false,
                    dmz_enroll: false,
                    dmz_edge: false,
                };
            }
            TopologyChoice::StandaloneFullNode => {
                self.sysname = "desk".to_owned();
                self.domain = "glenda.r9".to_owned();
                self.unlock_policy = UnlockPolicy::Passphrase;
                self.ephemeral_diskless = false;
                self.roles = RoleToggles {
                    venti: true,
                    fossil: true,
                    cpu: true,
                    gpu: self.hw.has_venus_gpu,
                    desktop: self.hw.has_venus_gpu || self.hw.has_draw,
                    audio_export: self.hw.has_audio,
                    r9sl: false,
                    dmz_web: false,
                    dmz_enroll: false,
                    dmz_edge: false,
                };
            }
            TopologyChoice::JoinExistingDomain => {
                self.sysname = "node01".to_owned();
                self.domain = "acme.r9".to_owned();
                self.unlock_policy = UnlockPolicy::PlatformSeed;
                self.roles = RoleToggles {
                    venti: false,
                    fossil: false,
                    cpu: true,
                    gpu: self.hw.has_venus_gpu,
                    desktop: false,
                    audio_export: false,
                    r9sl: false,
                    dmz_web: false,
                    dmz_enroll: false,
                    dmz_edge: false,
                };
            }
        }
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
    }

    /// Ingests an `r9join://` URI pasted by the operator, automatically populating `domain`,
    /// `authorityEndpoints`, `rootCaPub`, and staging `/tmp/inst-stage/bootstrap.r9tok`.
    pub fn ingest_r9join_uri(&mut self, uri: &str) -> Result<(), String> {
        let parsed = parse_r9join_uri(uri)?;
        let _ = fs::create_dir_all(STAGE_DIR);
        let tok_path = format!("{STAGE_DIR}/bootstrap.r9tok");
        fs::write(&tok_path, format!("{}\n", parsed.hmac_token_hex))
            .map_err(|e| format!("stage token: {e}"))?;

        self.topology = TopologyChoice::JoinExistingDomain;
        self.domain = parsed.domain;
        self.join_endpoints = vec![parsed.authority_endpoint];
        self.root_ca_pub_hex = Some(parsed.root_ca_pub_hex);
        self.join_method = EnrollmentMethod::TokenFile;
        self.join_token_uri_input = uri.to_owned();
        self.regenerate_or_patch_nix();
        Ok(())
    }

    /// Selects a discovered LAN `dom:authority` beacon to pre-fill `join_endpoints`.
    pub fn select_discovered_authority(&mut self, beacon: &HeardBeacon) {
        self.join_endpoints = vec![beacon.dial_endpoint.clone()];
        self.regenerate_or_patch_nix();
    }

    /// Returns real-time role dependency & hardware advisories for Step 3 UI display.
    pub fn role_warnings(&self) -> Vec<String> {
        let mut warns = Vec::new();
        if self.roles.fossil && !self.roles.venti && !self.discovery.has_live_venti() {
            warns.push(
                "Advisory: `services.fossil` is enabled without local `venti` and no live `venti` beacon was heard on LAN yet."
                    .to_owned(),
            );
        }
        if self.roles.r9sl && !self.hw.has_vmm {
            warns.push(
                "Hardware Warning: `services.r9sl` is checked, but `/dev/vm` (#V hypervisor) was not detected on this CPU."
                    .to_owned(),
            );
        }
        if (self.roles.gpu || self.roles.desktop) && !self.hw.has_venus_gpu && !self.hw.has_draw {
            warns.push(
                "Hardware Warning: `gpu`/`desktop` is checked, but neither `#G` (/dev/gpu) nor `#i` (/dev/draw) is active."
                    .to_owned(),
            );
        }
        if self.ephemeral_diskless && (self.roles.venti || self.roles.fossil) {
            warns.push(
                "Conflict: Diskless `ram-ephemeral` mode cannot host stateful `venti` or `fossil` partitions."
                    .to_owned(),
            );
        }
        warns
    }

    pub fn active_disk(&self) -> Option<&ProbedDisk> {
        self.selected_disk_idx.and_then(|i| self.hw.disks.get(i))
    }

    pub fn planned_partitions(&self) -> Vec<PlannedPartition> {
        if self.ephemeral_diskless {
            return Vec::new();
        }
        match self.active_disk() {
            Some(d) => plan_disk_partitions(d, self.roles.venti, self.roles.fossil),
            None => Vec::new(),
        }
    }

    /// Synthesizes `hardware.nix` + `configuration.nix` (or applies lossless CST patches if the user
    /// has already hand-edited comments/options in Step 5!), then validates via `r9-nixcfg`.
    pub fn regenerate_or_patch_nix(&mut self) {
        let parts = self.planned_partitions();
        self.hardware_nix_buf = emit_hardware_nix(
            &self.hw,
            self.active_disk(),
            &parts,
            self.ephemeral_diskless,
        );

        let draft_spec = self.build_draft_nodespec();
        if !self.user_customized_nix || self.config_nix_buf.is_empty() {
            self.config_nix_buf = emit_configuration_nix(&draft_spec);
        } else {
            // Preserve user's custom comments & imports via `rowan` lossless CST surgery!
            let mut buf = self.config_nix_buf.clone();
            if let Ok(p) = patch_nix_attr_lossless(
                &buf,
                &["networking", "sysname"],
                &NixValue::Str(self.sysname.clone()),
            ) {
                buf = p;
            }
            if let Ok(p) = patch_nix_attr_lossless(
                &buf,
                &["networking", "domain"],
                &NixValue::Str(self.domain.clone()),
            ) {
                buf = p;
            }
            for (role_key, enabled) in [
                ("cpu", self.roles.cpu),
                ("gpu", self.roles.gpu),
                ("desktop", self.roles.desktop),
                ("r9sl", self.roles.r9sl),
            ] {
                if let Ok(p) = patch_nix_attr_lossless(
                    &buf,
                    &["services", role_key, "enable"],
                    &NixValue::Bool(enabled),
                ) {
                    buf = p;
                }
            }
            if let Some(ref ca) = self.root_ca_pub_hex {
                let path: &[&str] = if draft_spec.authority.enable {
                    &["mesh", "authority", "rootCaPub"]
                } else {
                    &["mesh", "join", "rootCaPub"]
                };
                if let Ok(p) = patch_nix_attr_lossless(&buf, path, &NixValue::Str(ca.clone())) {
                    buf = p;
                }
            }
            self.config_nix_buf = buf;
        }

        self.revalidate_buffers();
    }

    /// Called whenever the operator edits `config_nix_buf` directly inside Step 5's Nix editor.
    pub fn on_user_edited_config_nix(&mut self, new_text: String) {
        self.config_nix_buf = new_text;
        self.user_customized_nix = true;
        self.revalidate_buffers();
    }

    pub fn revalidate_buffers(&mut self) -> Option<EvaluatedGeneration> {
        let mut mem = MemoryLoader::new();
        mem.insert("/cfg/r9/hardware.nix", &self.hardware_nix_buf);
        mem.insert("/cfg/r9/configuration.nix", &self.config_nix_buf);

        match evaluate_node_config(&mem, "/cfg/r9/configuration.nix", &self.hw.arch) {
            Ok(gen) => {
                self.last_validation = Ok(gen.generation_blake3.clone());
                Some(gen)
            }
            Err(e) => {
                self.last_validation = Err(e.to_string());
                None
            }
        }
    }

    /// Stages `/tmp/inst-stage/{hardware,configuration}.nix` and runs `/bin/r9-rebuild install`,
    /// streaming progress lines to `on_log_line`.
    pub fn commit_and_invoke_rebuild<F>(&mut self, mut on_log_line: F) -> Result<(), String>
    where
        F: FnMut(&str),
    {
        if self.revalidate_buffers().is_none() {
            return Err(format!(
                "cannot install while Nix validation fails: {:?}",
                self.last_validation
            ));
        }

        fs::create_dir_all(STAGE_DIR).map_err(|e| format!("mkdir {STAGE_DIR}: {e}"))?;
        let hw_path = format!("{STAGE_DIR}/hardware.nix");
        let cfg_path = format!("{STAGE_DIR}/configuration.nix");
        fs::write(&hw_path, &self.hardware_nix_buf).map_err(|e| format!("write {hw_path}: {e}"))?;
        fs::write(&cfg_path, &self.config_nix_buf).map_err(|e| format!("write {cfg_path}: {e}"))?;

        on_log_line(&format!("Staged declarative manifests in {STAGE_DIR}/"));
        on_log_line("Invoking /bin/r9-rebuild install --yes ...");

        let mut child = Command::new("/bin/r9-rebuild")
            .args(["install", "--config", &cfg_path, "--yes"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("spawn /bin/r9-rebuild: {e}"))?;

        if let Some(stdout) = child.stdout.take() {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                on_log_line(&line);
            }
        }

        let status = child.wait().map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!(
                "r9-rebuild install exited with status {:?}",
                status.code()
            ));
        }
        on_log_line("Installation complete! Ready to reboot into generation gen-0001.");
        Ok(())
    }

    fn build_draft_nodespec(&self) -> NodeSpec {
        let dev_base = self
            .active_disk()
            .map(|d| d.dev_dir.as_str())
            .unwrap_or("/dev/sdC0");

        let auth_enable = !matches!(self.topology, TopologyChoice::JoinExistingDomain);
        let auth_mode = if self.roles.dmz_enroll {
            AuthorityMode::SubordinateEnroll
        } else if self.topology == TopologyChoice::CompanySeedDa {
            AuthorityMode::CompanySeed
        } else {
            AuthorityMode::Standalone
        };

        let active_kid = if auth_mode == AuthorityMode::CompanySeed { 2 } else { 1 };
        let nvram_part = if self.ephemeral_diskless {
            "ram-ephemeral".to_owned()
        } else {
            format!("{dev_base}/r9nvram")
        };

        let token_file = if self.join_method == EnrollmentMethod::TokenFile {
            Some(format!("{STAGE_DIR}/bootstrap.r9tok"))
        } else {
            None
        };
        let bundle_file = if self.join_method == EnrollmentMethod::OfflineBundle {
            Some(format!("{STAGE_DIR}/approved.r9join"))
        } else {
            None
        };

        NodeSpec {
            state_version: "2026.12".to_owned(),
            arch: if self.hw.arch == "aarch64" {
                Arch::Aarch64
            } else {
                Arch::X86_64
            },
            rootfs_score: None,
            auto_upgrade: self.topology == TopologyChoice::JoinExistingDomain,
            sysname: self.sysname.clone(),
            domain: self.domain.clone(),
            require_no_legacy: true,
            nvram_partition: nvram_part,
            unlock_policy: self.unlock_policy.clone(),
            kernel_params: Vec::new(),
            authority: AuthoritySpec {
                enable: auth_enable,
                mode: auth_mode,
                root_ca_pub: if auth_enable {
                    self.root_ca_pub_hex.clone()
                } else {
                    None
                },
                active_signing_kid: active_kid,
                cluster_psk_ref: if self.topology == TopologyChoice::CompanySeedDa {
                    Some(format!("nvram://{}/cluster-psk", self.domain))
                } else {
                    None
                },
                fleet_nodes_dir: if self.topology == TopologyChoice::CompanySeedDa {
                    Some("/cfg/fleet/nodes".to_owned())
                } else {
                    None
                },
                groups: BTreeMap::new(),
                attenuated_groups: if self.roles.dmz_enroll {
                    vec!["members".to_owned()]
                } else {
                    Vec::new()
                },
            },
            join: JoinSpec {
                enable: !auth_enable,
                authority_endpoints: self.join_endpoints.clone(),
                root_ca_pub: if !auth_enable {
                    self.root_ca_pub_hex.clone().or_else(|| {
                        // Placeholder 64-hex pin until SAS pairing completes at Step 2
                        Some("0".repeat(64))
                    })
                } else {
                    None
                },
                enrollment_method: self.join_method.clone(),
                token_file,
                bundle_file,
                requested_groups: self.requested_groups.clone(),
            },
            services: ServiceRoles {
                venti: VentiRole {
                    enable: self.roles.venti && !self.ephemeral_diskless,
                    listen_addr: "tcp!*!17034".to_owned(),
                    arenas: vec![format!("{dev_base}/arenas0")],
                    index: vec![format!("{dev_base}/isect0")],
                    compression: "zstd:3".to_owned(),
                    beacon_tags: vec!["blake3".to_owned(), "zstd".to_owned()],
                },
                fossil: FossilRole {
                    enable: self.roles.fossil && !self.ephemeral_diskless,
                    partition: Some(format!("{dev_base}/fossil")),
                    venti_target: if self.roles.venti {
                        "local".to_owned()
                    } else {
                        "discover".to_owned()
                    },
                    snapshot_interval: "15m".to_owned(),
                    listen_addr: "tcp!*!564".to_owned(),
                },
                cpu: CpuRole {
                    enable: self.roles.cpu,
                    export_root: "/".to_owned(),
                    required_groups: vec!["compute".to_owned()],
                    migration_enable: true,
                },
                gpu: GpuRole {
                    enable: self.roles.gpu,
                    headless: !self.roles.desktop,
                    required_groups: vec!["gpu".to_owned()],
                    infer_daemon: self.roles.gpu && !self.roles.desktop,
                },
                desktop: DesktopRole {
                    enable: self.roles.desktop,
                    vdbar_enable: true,
                    local_workspaces: 4,
                    auto_launch: vec!["acme".to_owned()],
                    export_remote_rio: false,
                },
                audio: AudioRole {
                    enable: self.roles.desktop || self.roles.audio_export,
                    export_sink: self.roles.audio_export,
                    instance: self.sysname.clone(),
                },
                r9sl: R9SlRole {
                    enable: self.roles.r9sl,
                    vcpus: 4,
                    memory_mib: 4096,
                    seamless_wayland: true,
                },
                dmz: DmzRoles {
                    web_enable: self.roles.dmz_web,
                    enroll_enable: self.roles.dmz_enroll,
                    edge_enable: self.roles.dmz_edge,
                },
            },
        }
    }
}
```

---

## 7. Frontend 1: Raw `/dev/cons` + `/dev/consctl` TUI Wizard (`src/tui.rs`)

When running over a serial console (`x86_64` COM1 or `aarch64` PL011) or with `inst --tui`, `tui.rs` opens `/dev/cons` and holds `/dev/consctl` open with `"rawon"` in an RAII guard (`RawConsGuard`) so any panic or early exit automatically restores `"rawoff"` cooked line mode. It decodes both standard ANSI escape sequences (`\x1b[A`/`\x1b[B` over SSH/QEMU serial) and native Plan 9 private-use UTF-8 arrow runes (`\u{F00E}` Up, `\u{F080}`/`\u{F00F}` Down), and includes an inline line-numbered `.nix` buffer editor in Step 5 so headless operators can edit or add Nix lines right over UART!

```rust
// sys/src/cmd/inst/src/tui.rs
#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};

use crate::wizard::{TopologyChoice, WizardCore, WizardStep};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum KeyEvt {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Space,
    Tab,
    Backtab,
    Quit,
    Char(char),
}

struct RawCons {
    cons: File,
    consctl: Option<File>,
}

impl RawCons {
    fn open() -> Result<Self, String> {
        let cons = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/cons")
            .map_err(|e| format!("open /dev/cons: {e}"))?;
        let mut consctl = OpenOptions::new().write(true).open("/dev/consctl").ok();
        if let Some(ref mut ctl) = consctl {
            let _ = ctl.write_all(b"rawon");
        }
        Ok(Self { cons, consctl })
    }

    fn set_raw(&mut self, raw: bool) {
        if let Some(ref mut ctl) = self.consctl {
            let _ = ctl.write_all(if raw { b"rawon" } else { b"rawoff" });
        }
    }

    fn read_key(&mut self) -> Result<KeyEvt, String> {
        let ch = read_utf8_rune(&mut self.cons)?;
        match ch {
            '\n' | '\r' => Ok(KeyEvt::Enter),
            ' ' => Ok(KeyEvt::Space),
            '\t' => Ok(KeyEvt::Tab),
            'q' | '\x03' => Ok(KeyEvt::Quit),
            // Native Plan 9 `/dev/cons` arrow runes (`Khome`..`Kdown`)
            '\u{F00E}' => Ok(KeyEvt::Up),
            '\u{F00F}' | '\u{F080}' => Ok(KeyEvt::Down),
            '\u{F011}' => Ok(KeyEvt::Left),
            '\u{F012}' => Ok(KeyEvt::Right),
            // ANSI CSI sequences over UART / QEMU `-serial stdio`
            '\x1b' => {
                let next = read_utf8_rune(&mut self.cons).unwrap_or('[');
                if next == '[' {
                    match read_utf8_rune(&mut self.cons).unwrap_or('A') {
                        'A' => Ok(KeyEvt::Up),
                        'B' => Ok(KeyEvt::Down),
                        'C' => Ok(KeyEvt::Right),
                        'D' => Ok(KeyEvt::Left),
                        'Z' => Ok(KeyEvt::Backtab),
                        _ => Ok(KeyEvt::Tab),
                    }
                } else {
                    Ok(KeyEvt::Backtab)
                }
            }
            c => Ok(KeyEvt::Char(c)),
        }
    }

    /// Temporarily switches `/dev/consctl` back to cooked `"rawoff"` mode to read an edited line cleanly.
    fn prompt_cooked_line(&mut self, prompt: &str) -> Result<String, String> {
        self.set_raw(false);
        let _ = self.cons.write_all(prompt.as_bytes());
        let mut line = String::new();
        let mut b = [0u8; 1];
        while self.cons.read(&mut b).unwrap_or(0) == 1 {
            if b[0] == b'\n' || b[0] == b'\r' {
                break;
            }
            line.push(b[0] as char);
        }
        self.set_raw(true);
        Ok(line.trim().to_owned())
    }
}

impl Drop for RawCons {
    fn drop(&mut self) {
        if let Some(ref mut ctl) = self.consctl {
            let _ = ctl.write_all(b"rawoff");
        }
    }
}

pub fn run_tui_wizard(core: &mut WizardCore) -> Result<(), String> {
    let mut term = RawCons::open()?;
    let mut cursor: usize = 0;

    loop {
        render_tui_screen(&mut term.cons, core, cursor)?;
        let evt = term.read_key()?;

        match evt {
            KeyEvt::Quit => {
                let _ = term.cons.write_all(b"\x1b[2J\x1b[HAborted Plan r9 installer.\n");
                return Ok(());
            }
            KeyEvt::Right | KeyEvt::Tab => {
                core.step = core.step.next();
                cursor = 0;
            }
            KeyEvt::Left | KeyEvt::Backtab => {
                core.step = core.step.prev();
                cursor = 0;
            }
            KeyEvt::Up => cursor = cursor.saturating_sub(1),
            KeyEvt::Down => cursor = cursor.saturating_add(1),
            KeyEvt::Space | KeyEvt::Enter => {
                if handle_step_activation(&mut term, core, &mut cursor)? {
                    return Ok(());
                }
            }
            KeyEvt::Char(c) => {
                if handle_step_hotkey(&mut term, core, c)? {
                    return Ok(());
                }
            }
        }
    }
}

fn render_tui_screen(out: &mut File, core: &WizardCore, cursor: usize) -> Result<(), String> {
    let mut s = String::with_capacity(4096);
    // Clear screen & draw step breadcrumb bar
    s.push_str("\x1b[2J\x1b[H");
    s.push_str("==============================================================================\n");
    s.push_str(&format!(
        " Plan r9 Declarative Nix Installer ({})  |  Active Step: {}\n",
        core.hw.arch,
        core.step.title()
    ));
    s.push_str(" [Up/Down] Navigate  [Space/Enter] Select/Edit  [Tab / <- ->] Next/Prev  [q] Quit\n");
    s.push_str("==============================================================================\n\n");

    match core.step {
        WizardStep::Topology => {
            let items = [
                (
                    TopologyChoice::CompanySeedDa,
                    "1A. Initialize Company / Cluster Seed Domain Authority (da01)",
                    "Mints Root CA kid=1 (offline backup) + active Sub-CA kid=2 + /n/dom registry.",
                ),
                (
                    TopologyChoice::StandaloneFullNode,
                    "1B. Initialize Standalone Independent Node (Full Service Stack)",
                    "Runs personal DA + Venti + Fossil + CPU/GPU + Rio desktop on one machine.",
                ),
                (
                    TopologyChoice::JoinExistingDomain,
                    "2.  Join Existing Mesh Domain (Composable Service Roles)",
                    "Pairs via LAN SAS code, r9join:// token, or offline USB .r9join bundle.",
                ),
            ];
            for (i, (choice, label, desc)) in items.iter().enumerate() {
                let sel = if cursor % 3 == i { ">" } else { " " };
                let mark = if core.topology == *choice { "(*)" } else { "( )" };
                s.push_str(&format!(" {sel} {mark} {label}\n       {desc}\n\n"));
            }

            let beacons = core.discovery.snapshot();
            s.push_str(" --- Live MeshBeaconV1 Traffic Heard on [ff02::9:9]!9999 ---\n");
            if beacons.is_empty() {
                s.push_str("   (Listening passively for LAN domain authorities...)\n");
            } else {
                for b in beacons.iter().take(5) {
                    s.push_str(&format!(
                        "   • {}:{} @ {}  (node={}.. age={}s) [UNVERIFIED HINT]\n",
                        b.res_class,
                        b.res_instance,
                        b.dial_endpoint,
                        &b.node_id_hex[..8],
                        b.last_seen_secs_ago
                    ));
                }
            }
        }

        WizardStep::IdentityAndTrust => {
            let fields = [
                format!("Sysname (/dev/sysname) : {}", core.sysname),
                format!("Mesh Domain            : {}", core.domain),
                format!("r9nvram Unlock Policy  : {:?}", core.unlock_policy),
                if core.topology == TopologyChoice::JoinExistingDomain {
                    format!("Authority Endpoint(s)  : {}", core.join_endpoints.join(", "))
                } else {
                    format!("Authority Mode         : {:?}", core.topology)
                },
                if core.topology == TopologyChoice::JoinExistingDomain {
                    format!(
                        "Paste r9join:// Token  : {}",
                        if core.join_token_uri_input.is_empty() {
                            "<press Enter to paste r9join:// URI or [p] for live SAS pairing>"
                        } else {
                            &core.join_token_uri_input
                        }
                    )
                } else {
                    "Root CA Genesis        : Minted automatically during `r9-rebuild install`".to_owned()
                },
            ];
            for (i, f) in fields.iter().enumerate() {
                let sel = if cursor % fields.len() == i { ">" } else { " " };
                s.push_str(&format!(" {sel} {f}\n"));
            }
        }

        WizardStep::ServiceRoles => {
            let rows = [
                (core.roles.venti, "services.venti    — BLAKE3 + Zstd Immutable CAS Arena"),
                (core.roles.fossil, "services.fossil   — Snapshot Fossil (QTLEASED + BulkPage)"),
                (core.roles.cpu, "services.cpu      — Compute Worker (exportfs + migd)"),
                (core.roles.gpu, "services.gpu      — #G VirtIO-GPU Venus + r9-infer"),
                (core.roles.desktop, "services.desktop  — Graphical Seat (rio + vdbar + acme)"),
                (core.roles.audio_export, "services.audio    — Export #A Synchronized Network Sink"),
                (core.roles.r9sl, "services.r9sl     — #V Linux Wayland MicroVM (/n/linux)"),
                (core.roles.dmz_enroll, "services.dmz      — Subordinate Public .r9enroll Onboarding"),
            ];
            for (i, (on, label)) in rows.iter().enumerate() {
                let sel = if cursor % rows.len() == i { ">" } else { " " };
                let chk = if *on { "[x]" } else { "[ ]" };
                s.push_str(&format!(" {sel} {chk} {label}\n"));
            }
            let warns = core.role_warnings();
            if !warns.is_empty() {
                s.push_str("\n Advisories:\n");
                for w in warns {
                    s.push_str(&format!("   ! {w}\n"));
                }
            }
        }

        WizardStep::StoragePlan => {
            s.push_str(&format!(
                " Diskless RAM-Ephemeral Mode: {}  (Press [e] to toggle)\n\n",
                if core.ephemeral_diskless { "ENABLED" } else { "disabled" }
            ));
            if core.hw.disks.is_empty() {
                s.push_str("   No block devices found in /dev/sd* or /dev/nvme*; using ram-ephemeral.\n");
            } else {
                for (i, d) in core.hw.disks.iter().enumerate() {
                    let sel = if cursor % core.hw.disks.len() == i { ">" } else { " " };
                    let mark = if core.selected_disk_idx == Some(i) && !core.ephemeral_diskless {
                        "(*)"
                    } else {
                        "( )"
                    };
                    s.push_str(&format!(
                        " {sel} {mark} {} — {} ({} GiB)\n",
                        d.dev_dir,
                        d.model,
                        d.total_bytes / (1024 * 1024 * 1024)
                    ));
                }
                s.push_str("\n Planned 8 KiB-Aligned Partitions:\n");
                for p in core.planned_partitions() {
                    s.push_str(&format!(
                        "   • {:<10} start={:<12} size={} MiB\n",
                        p.name,
                        p.start_byte,
                        p.size_bytes / (1024 * 1024)
                    ));
                }
            }
        }

        WizardStep::ReviewAndEditNix => {
            match &core.last_validation {
                Ok(hash) => s.push_str(&format!(" [VALID NIX] Generation BLAKE3: {}\n", &hash[..32])),
                Err(err) => s.push_str(&format!(" [SCHEMA ERROR] {err}\n")),
            }
            s.push_str(" Press [e] to edit a line number, [a] to append a line, [r] to reset to preset.\n");
            s.push_str(" --- /cfg/r9/configuration.nix ---\n");
            for (idx, line) in core.config_nix_buf.lines().enumerate().take(24) {
                s.push_str(&format!(" {:>2} | {line}\n", idx + 1));
            }
        }

        WizardStep::CommitInstall => {
            s.push_str(" Ready to synthesize `/cfg/r9/{hardware,configuration}.nix` and run:\n");
            s.push_str("   /bin/r9-rebuild install --config /tmp/inst-stage/configuration.nix --yes\n\n");
            match &core.last_validation {
                Ok(h) => s.push_str(&format!(
                    " Validation Gate: GREEN (digest={})\n\n Press [Enter] to format disks, seal r9nvram, and install!\n",
                    h
                )),
                Err(e) => s.push_str(&format!(
                    " Validation Gate: BLOCKED — fix Step 5 error first:\n   {e}\n"
                )),
            }
        }
    }

    out.write_all(s.as_bytes()).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())
}

fn handle_step_activation(
    term: &mut RawCons,
    core: &mut WizardCore,
    cursor: &mut usize,
) -> Result<bool, String> {
    match core.step {
        WizardStep::Topology => {
            let choice = match *cursor % 3 {
                0 => TopologyChoice::CompanySeedDa,
                1 => TopologyChoice::StandaloneFullNode,
                _ => TopologyChoice::JoinExistingDomain,
            };
            core.apply_topology_preset(choice);
        }
        WizardStep::IdentityAndTrust => match *cursor % 5 {
            0 => {
                let v = term.prompt_cooked_line("\nNew sysname: ")?;
                if !v.is_empty() {
                    core.sysname = v;
                    core.regenerate_or_patch_nix();
                }
            }
            1 => {
                let v = term.prompt_cooked_line("\nNew mesh domain: ")?;
                if !v.is_empty() {
                    core.domain = v;
                    core.regenerate_or_patch_nix();
                }
            }
            3 if core.topology == TopologyChoice::JoinExistingDomain => {
                let v = term.prompt_cooked_line("\nAuthority IP:port: ")?;
                if !v.is_empty() {
                    core.join_endpoints = vec![v];
                    core.regenerate_or_patch_nix();
                }
            }
            4 if core.topology == TopologyChoice::JoinExistingDomain => {
                let v = term.prompt_cooked_line("\nr9join:// URI: ")?;
                if !v.is_empty() {
                    let _ = core.ingest_r9join_uri(&v);
                }
            }
            _ => {}
        },
        WizardStep::ServiceRoles => {
            match *cursor % 8 {
                0 => core.roles.venti = !core.roles.venti,
                1 => core.roles.fossil = !core.roles.fossil,
                2 => core.roles.cpu = !core.roles.cpu,
                3 => core.roles.gpu = !core.roles.gpu,
                4 => core.roles.desktop = !core.roles.desktop,
                5 => core.roles.audio_export = !core.roles.audio_export,
                6 => core.roles.r9sl = !core.roles.r9sl,
                _ => core.roles.dmz_enroll = !core.roles.dmz_enroll,
            }
            core.regenerate_or_patch_nix();
        }
        WizardStep::StoragePlan => {
            if !core.hw.disks.is_empty() {
                core.selected_disk_idx = Some(*cursor % core.hw.disks.len());
                core.ephemeral_diskless = false;
                core.regenerate_or_patch_nix();
            }
        }
        WizardStep::ReviewAndEditNix => {}
        WizardStep::CommitInstall => {
            let _ = term.cons.write_all(b"\n--- Executing r9-rebuild install ---\n");
            let mut cons_clone = term.cons.try_clone().map_err(|e| e.to_string())?;
            core.commit_and_invoke_rebuild(|line| {
                let _ = writeln!(cons_clone, "  {line}");
            })?;
            let _ = term
                .cons
                .write_all(b"\nSUCCESS. Press Enter to exit installer and reboot.\n");
            let _ = term.read_key();
            return Ok(true);
        }
    }
    Ok(false)
}

fn handle_step_hotkey(
    term: &mut RawCons,
    core: &mut WizardCore,
    ch: char,
) -> Result<bool, String> {
    if core.step == WizardStep::StoragePlan && ch == 'e' {
        core.ephemeral_diskless = !core.ephemeral_diskless;
        core.regenerate_or_patch_nix();
    } else if core.step == WizardStep::ReviewAndEditNix {
        match ch {
            'e' => {
                let num_s = term.prompt_cooked_line("\nLine number to replace: ")?;
                if let Ok(line_no) = num_s.parse::<usize>() {
                    let mut lines: Vec<String> =
                        core.config_nix_buf.lines().map(ToOwned::to_owned).collect();
                    if line_no >= 1 && line_no <= lines.len() {
                        let rep = term.prompt_cooked_line("New Nix line: ")?;
                        lines[line_no - 1] = rep;
                        core.on_user_edited_config_nix(format!("{}\n", lines.join("\n")));
                    }
                }
            }
            'r' => {
                core.user_customized_nix = false;
                core.regenerate_or_patch_nix();
            }
            _ => {}
        }
    }
    Ok(false)
}

fn read_utf8_rune(f: &mut File) -> Result<char, String> {
    let mut b = [0u8; 4];
    if f.read(&mut b[..1]).map_err(|e| e.to_string())? == 0 {
        return Err("EOF on /dev/cons".to_owned());
    }
    let width = if b[0] < 0x80 {
        1
    } else if (b[0] & 0xE0) == 0xC0 {
        2
    } else if (b[0] & 0xF0) == 0xE0 {
        3
    } else {
        4
    };
    let mut have = 1;
    while have < width {
        let n = f.read(&mut b[have..width]).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        have += n;
    }
    Ok(std::str::from_utf8(&b[..have])
        .ok()
        .and_then(|s| s.chars().next())
        .unwrap_or('\u{FFFD}'))
}
```

---

## 8. Frontend 2: `r9-gpui` + `gpui-kit` Graphical Wizard (`src/gui.rs`)

When `#G` (`/dev/gpu` VirtIO-GPU Venus) is active, `gui.rs` launches an `r9-gpui` window (either full-screen on bare initrd `#G0` scanout or inside a `rio` `/dev/wsys` window when invoked from a live desktop ISO).

### Key Graphical Capabilities (`gpui-kit` Integration)
1. **Two-Column Shell Layout:** Left rail displays the 6 interactive step pills with live checkmarks; main content canvas renders cards for the active step; sticky bottom footer shows the real-time `r9-nixcfg` validation badge (`GREEN: BLAKE3 ...` or `RED: line:col diagnostic`) plus **Back / Next / Install** buttons.
2. **Live `MeshBeaconV1` Polling Task (`cx.spawn`):** Every 1,000 ms on `R9Dispatcher`, the view snapshots `DiscoveryTable` and updates the live LAN domain cards—clicking **`Use Discovered Authority`** on `da01`'s beacon card immediately populates Step 2's endpoint and offers one-click **Start Live SAS Pairing** (rendering the oversized `7f3a-9c12` / `SNARF-FOSSIL-QUARTZ-CHORD` verification badge while a background worker awaits `domctl approve`).
3. **Full `gpui-kit` Rope + Pure-Rust `syntect` `.nix` Code Editor (Step 5):** Mounts `gpui-kit`'s virtualized code editor (`InputState::new(window, cx).code_editor("nix").line_number(true)`) directly over `core.config_nix_buf` and `core.hardware_nix_buf` tabs, supporting Plan 9 `/dev/snarf` copy/paste and live per-keystroke `r9-nixcfg` AST validation!

```rust
// sys/src/cmd/inst/src/gui.rs
#![forbid(unsafe_code)]
#![cfg(feature = "gpui-frontend")]

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    div, prelude::*, px, rgb, App, Application, Context, Entity, SharedString, Window,
    WindowOptions,
};
use gpui_kit::button::{Button, ButtonVariants};
use gpui_kit::checkbox::Checkbox;
use gpui_kit::input::{InputEvent, InputState, TextInput};

use crate::pairing::{await_lan_sas_approval, initiate_lan_sas_handshake, SasFingerprint};
use crate::wizard::{TopologyChoice, WizardCore, WizardStep, STAGE_DIR};

#[derive(Copy, Clone, PartialEq, Eq)]
enum NixFileTab {
    ConfigurationNix,
    HardwareNix,
}

pub struct InstallerGuiView {
    core: WizardCore,
    active_tab: NixFileTab,
    nix_editor: Entity<InputState>,
    sysname_input: Entity<InputState>,
    domain_input: Entity<InputState>,
    join_uri_input: Entity<InputState>,
    active_sas: Option<(SasFingerprint, String)>, // (SAS badge, status text)
    install_logs: Vec<String>,
    installing: bool,
}

impl InstallerGuiView {
    pub fn new(core: WizardCore, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let initial_nix = core.config_nix_buf.clone();
        let initial_sys = core.sysname.clone();
        let initial_dom = core.domain.clone();

        let nix_editor = cx.new(|cx| {
            let mut st = InputState::new(window, cx)
                .code_editor("nix")
                .line_number(true);
            st.set_value(initial_nix, window, cx);
            st
        });

        let sysname_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("e.g. da01, desk, gpu04");
            st.set_value(initial_sys, window, cx);
            st
        });

        let domain_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("e.g. acme.r9, glenda.r9");
            st.set_value(initial_dom, window, cx);
            st
        });

        let join_uri_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("r9join://acme.r9@10.20.0.2:564#ca=<64-hex>&tok=<hex>")
        });

        // Subscribe to live edits in the Step 5 `.nix` code editor -> validate in <2 ms via `r9-nixcfg`!
        cx.subscribe_in(&nix_editor, window, |this, state, evt: &InputEvent, _win, cx| {
            if matches!(evt, InputEvent::Change) && this.active_tab == NixFileTab::ConfigurationNix {
                let text = state.read(cx).value().to_string();
                this.core.on_user_edited_config_nix(text);
                cx.notify();
            }
        })
        .detach();

        // 1 Hz repaint timer on `R9Dispatcher` to refresh `[ff02::9:9]!9999` beacon ages
        cx.spawn(async move |weak_view, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let alive = weak_view
                .update(cx, |_this, cx| {
                    cx.notify();
                })
                .is_ok();
            if !alive {
                break;
            }
        })
        .detach();

        Self {
            core,
            active_tab: NixFileTab::ConfigurationNix,
            nix_editor,
            sysname_input,
            domain_input,
            join_uri_input,
            active_sas: None,
            install_logs: Vec::new(),
            installing: false,
        }
    }

    fn sync_editor_from_core(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target_txt = match self.active_tab {
            NixFileTab::ConfigurationNix => self.core.config_nix_buf.clone(),
            NixFileTab::HardwareNix => self.core.hardware_nix_buf.clone(),
        };
        self.nix_editor.update(cx, |ed, cx| {
            ed.set_value(target_txt, window, cx);
        });
    }

    fn start_live_sas_pairing(&mut self, cx: &mut Context<Self>) {
        let endpoint = self
            .core
            .join_endpoints
            .first()
            .cloned()
            .unwrap_or_else(|| "10.20.0.2:564".to_owned());
        let sysname = self.core.sysname.clone();
        let domain = self.core.domain.clone();
        let groups = self.core.requested_groups.clone();

        // Ephemeral 32B public keys read from `/dev/random` for CSR handshake
        let mut x_pub = [0u8; 32];
        let mut ed_pub = [0u8; 32];
        if let Ok(mut rnd) = std::fs::File::open("/dev/random") {
            use std::io::Read;
            let _ = rnd.read_exact(&mut x_pub);
            let _ = rnd.read_exact(&mut ed_pub);
        }

        cx.spawn(async move |weak_view, cx| {
            let handshake = cx
                .background_executor()
                .spawn(async move {
                    initiate_lan_sas_handshake(&endpoint, &sysname, &domain, &groups, &x_pub, &ed_pub)
                })
                .await;

            match handshake {
                Ok((sas, ca_hex, tcp_stream)) => {
                    let _ = weak_view.update(cx, |this, cx| {
                        this.active_sas = Some((
                            sas,
                            "Run `domctl approve <SAS>` on Domain Authority...".to_owned(),
                        ));
                        this.core.root_ca_pub_hex = Some(ca_hex);
                        this.core.regenerate_or_patch_nix();
                        cx.notify();
                    });

                    let bundle_path = format!("{STAGE_DIR}/approved.r9join");
                    let wait_res = cx
                        .background_executor()
                        .spawn(async move { await_lan_sas_approval(tcp_stream, &bundle_path) })
                        .await;

                    let _ = weak_view.update(cx, |this, cx| {
                        if let Some((ref sas_fp, _)) = this.active_sas.clone() {
                            match wait_res {
                                Ok(()) => {
                                    this.active_sas = Some((
                                        sas_fp.clone(),
                                        "APPROVED! Signed 152B MeshCert & seed staged.".to_owned(),
                                    ));
                                    this.core.join_method =
                                        r9_nixcfg::schema::EnrollmentMethod::OfflineBundle;
                                    this.core.regenerate_or_patch_nix();
                                }
                                Err(e) => {
                                    this.active_sas =
                                        Some((sas_fp.clone(), format!("Pairing error: {e}")));
                                }
                            }
                        }
                        cx.notify();
                    });
                }
                Err(e) => {
                    let _ = weak_view.update(cx, |this, cx| {
                        this.install_logs.push(format!("SAS connect error: {e}"));
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }
}

impl Render for InstallerGuiView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let validation_ok = self.core.last_validation.is_ok();
        let validation_banner: SharedString = match &self.core.last_validation {
            Ok(digest) => format!("r9-nixcfg VALID  •  BLAKE3: {}…", &digest[..24]).into(),
            Err(err) => format!("Schema Error: {err}").into(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x11161d))
            .text_color(rgb(0xe6edf3))
            // Main 2-column body (Step Sidebar + Active Step Canvas)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    // Left Step Navigation Rail
                    .child(self.render_sidebar(window, cx))
                    // Right Step Content Area
                    .child(
                        div()
                            .flex_1()
                            .p(px(24.0))
                            .flex()
                            .flex_col()
                            .gap(px(16.0))
                            .overflow_y_scroll()
                            .child(self.render_active_step(window, cx)),
                    ),
            )
            // Sticky Bottom Validation & Navigation Footer
            .child(
                div()
                    .h(px(56.0))
                    .px(px(20.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(rgb(0x161b22))
                    .border_t_1()
                    .border_color(rgb(0x30363d))
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(4.0))
                            .bg(if validation_ok {
                                rgb(0x123824)
                            } else {
                                rgb(0x3d161b)
                            })
                            .text_color(if validation_ok {
                                rgb(0x3fb950)
                            } else {
                                rgb(0xff7b72)
                            })
                            .child(validation_banner),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(12.0))
                            .child(
                                Button::new("btn-prev")
                                    .label("← Back")
                                    .on_click(cx.listener(|this, _evt, win, cx| {
                                        this.core.step = this.core.step.prev();
                                        this.sync_editor_from_core(win, cx);
                                        cx.notify();
                                    })),
                            )
                            .child(if self.core.step != WizardStep::CommitInstall {
                                Button::new("btn-next")
                                    .primary()
                                    .label("Next Step →")
                                    .on_click(cx.listener(|this, _evt, win, cx| {
                                        this.core.step = this.core.step.next();
                                        this.sync_editor_from_core(win, cx);
                                        cx.notify();
                                    }))
                            } else {
                                Button::new("btn-commit")
                                    .primary()
                                    .disabled(!validation_ok || self.installing)
                                    .label("Commit .nix & Run r9-rebuild install")
                                    .on_click(cx.listener(|this, _evt, _win, cx| {
                                        this.installing = true;
                                        let mut logs = Vec::new();
                                        let res = this.core.commit_and_invoke_rebuild(|l| {
                                            logs.push(l.to_owned());
                                        });
                                        if let Err(e) = res {
                                            logs.push(format!("ERROR: {e}"));
                                            this.installing = false;
                                        }
                                        this.install_logs = logs;
                                        cx.notify();
                                    }))
                            }),
                    ),
            )
    }
}

impl InstallerGuiView {
    fn render_sidebar(&self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let steps = [
            WizardStep::Topology,
            WizardStep::IdentityAndTrust,
            WizardStep::ServiceRoles,
            WizardStep::StoragePlan,
            WizardStep::ReviewAndEditNix,
            WizardStep::CommitInstall,
        ];

        let mut col = div()
            .w(px(240.0))
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .bg(rgb(0x0d1117))
            .border_r_1()
            .border_color(rgb(0x30363d))
            .child(
                div()
                    .pb(px(12.0))
                    .text_size(px(16.0))
                    .child(format!("Plan r9 Installer ({})", self.core.hw.arch)),
            );

        for st in steps {
            let is_cur = self.core.step == st;
            col = col.child(
                div()
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(6.0))
                    .bg(if is_cur { rgb(0x1f6feb) } else { rgb(0x161b22) })
                    .child(st.title())
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _evt, win, cx| {
                            this.core.step = st;
                            this.sync_editor_from_core(win, cx);
                            cx.notify();
                        }),
                    ),
            );
        }
        col
    }

    fn render_active_step(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        match self.core.step {
            WizardStep::Topology => {
                let mut pane = div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(div().text_size(px(20.0)).child("Select Cryptographic Topology Mode"));

                for (choice, title, subtitle) in [
                    (
                        TopologyChoice::CompanySeedDa,
                        "1A. First Node in Company / Cluster Network (Seed Domain Authority)",
                        "Mints Root CA kid=1 (exported offline) + active Sub-CA kid=2 + /n/dom fleet registry.",
                    ),
                    (
                        TopologyChoice::StandaloneFullNode,
                        "1B. Independent Single-Node Full Service Stack",
                        "Self-contained personal authority running Venti, Fossil, CPU/GPU, and Rio desktop.",
                    ),
                    (
                        TopologyChoice::JoinExistingDomain,
                        "2. Join Existing Mesh Domain (Select Composable Roles)",
                        "Pairs with an existing Domain Authority via LAN SAS, r9join:// token, or offline USB.",
                    ),
                ] {
                    let active = self.core.topology == choice;
                    pane = pane.child(
                        div()
                            .p(px(14.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(if active { rgb(0x58a6ff) } else { rgb(0x30363d) })
                            .bg(if active { rgb(0x162336) } else { rgb(0x161b22) })
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(div().text_size(px(15.0)).child(title))
                            .child(div().text_color(rgb(0x8b949e)).child(subtitle))
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(move |this, _evt, win, cx| {
                                    this.core.apply_topology_preset(choice);
                                    this.sync_editor_from_core(win, cx);
                                    cx.notify();
                                }),
                            ),
                    );
                }

                // Live `MeshBeaconV1` discovery cards
                let beacons = self.core.discovery.snapshot();
                let mut b_sec = div()
                    .mt(px(12.0))
                    .p(px(12.0))
                    .rounded(px(8.0))
                    .bg(rgb(0x0d1117))
                    .border_1()
                    .border_color(rgb(0x30363d))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child("Live MeshBeaconV1 Broadcasts Heard on [ff02::9:9]!9999");

                if beacons.is_empty() {
                    b_sec = b_sec.child(
                        div()
                            .text_color(rgb(0x8b949e))
                            .child("Listening passively for domain authorities..."),
                    );
                } else {
                    for b in beacons {
                        let b_clone = b.clone();
                        b_sec = b_sec.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(format!(
                                    "{}:{} @ {} (node {}… • {}s ago)",
                                    b.res_class,
                                    b.res_instance,
                                    b.dial_endpoint,
                                    &b.node_id_hex[..8],
                                    b.last_seen_secs_ago
                                ))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "use-{}",
                                        b.node_id_hex
                                    )))
                                    .label("Join This Authority")
                                    .on_click(cx.listener(move |this, _evt, win, cx| {
                                        this.core.apply_topology_preset(
                                            TopologyChoice::JoinExistingDomain,
                                        );
                                        this.core.select_discovered_authority(&b_clone);
                                        this.core.step = WizardStep::IdentityAndTrust;
                                        this.sync_editor_from_core(win, cx);
                                        cx.notify();
                                    })),
                                ),
                        );
                    }
                }
                pane.child(b_sec)
            }

            WizardStep::IdentityAndTrust => {
                let mut pane = div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(div().text_size(px(20.0)).child("Node Identity & Cryptographic Trust"))
                    .child(div().child("Node Hostname (networking.sysname):"))
                    .child(TextInput::new(&self.sysname_input))
                    .child(div().child("Mesh Domain (networking.domain):"))
                    .child(TextInput::new(&self.domain_input))
                    .child(
                        Button::new("apply-ident")
                            .label("Apply Hostname & Domain")
                            .on_click(cx.listener(|this, _evt, win, cx| {
                                this.core.sysname =
                                    this.sysname_input.read(cx).value().to_string();
                                this.core.domain = this.domain_input.read(cx).value().to_string();
                                this.core.regenerate_or_patch_nix();
                                this.sync_editor_from_core(win, cx);
                                cx.notify();
                            })),
                    );

                if self.core.topology == TopologyChoice::JoinExistingDomain {
                    pane = pane
                        .child(div().mt(px(8.0)).child("Option A — Live Zero-USB LAN SAS Pairing:"))
                        .child(
                            Button::new("btn-sas")
                                .primary()
                                .label("Initiate Live BLAKE3 SAS Pairing with da01")
                                .on_click(cx.listener(|this, _evt, _win, cx| {
                                    this.start_live_sas_pairing(cx);
                                })),
                        );

                    if let Some((ref sas, ref status)) = self.active_sas {
                        pane = pane.child(
                            div()
                                .p(px(16.0))
                                .rounded(px(8.0))
                                .bg(rgb(0x162336))
                                .border_1()
                                .border_color(rgb(0x58a6ff))
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(24.0))
                                        .child(format!("SAS: {}   ({})", sas.hex_code, sas.word_code)),
                                )
                                .child(div().text_color(rgb(0x8b949e)).child(status.clone())),
                        );
                    }

                    pane = pane
                        .child(div().mt(px(8.0)).child("Option B — Pre-Generated r9join:// Token:"))
                        .child(TextInput::new(&self.join_uri_input))
                        .child(
                            Button::new("btn-ingest-uri")
                                .label("Ingest r9join:// Token")
                                .on_click(cx.listener(|this, _evt, win, cx| {
                                    let uri = this.join_uri_input.read(cx).value().to_string();
                                    let _ = this.core.ingest_r9join_uri(&uri);
                                    this.sync_editor_from_core(win, cx);
                                    cx.notify();
                                })),
                        );
                }
                pane
            }

            WizardStep::ServiceRoles => {
                let mut pane = div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(div().text_size(px(20.0)).child("Select Composable Service Roles"))
                    .child(
                        Checkbox::new("chk-venti")
                            .checked(self.core.roles.venti)
                            .label("services.venti — BLAKE3 + Zstd Immutable CAS Archival Arena")
                            .on_click(cx.listener(|this, _checked, win, cx| {
                                this.core.roles.venti = !this.core.roles.venti;
                                this.core.regenerate_or_patch_nix();
                                this.sync_editor_from_core(win, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("chk-fossil")
                            .checked(self.core.roles.fossil)
                            .label("services.fossil — Snapshot Fossil (QTLEASED + BulkPage)")
                            .on_click(cx.listener(|this, _checked, win, cx| {
                                this.core.roles.fossil = !this.core.roles.fossil;
                                this.core.regenerate_or_patch_nix();
                                this.sync_editor_from_core(win, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("chk-cpu")
                            .checked(self.core.roles.cpu)
                            .label("services.cpu — Compute Worker (9P2000.aead exportfs + migd)")
                            .on_click(cx.listener(|this, _checked, win, cx| {
                                this.core.roles.cpu = !this.core.roles.cpu;
                                this.core.regenerate_or_patch_nix();
                                this.sync_editor_from_core(win, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("chk-gpu")
                            .checked(self.core.roles.gpu)
                            .label("services.gpu — #G VirtIO-GPU Venus Export + r9-infer")
                            .on_click(cx.listener(|this, _checked, win, cx| {
                                this.core.roles.gpu = !this.core.roles.gpu;
                                this.core.regenerate_or_patch_nix();
                                this.sync_editor_from_core(win, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("chk-desk")
                            .checked(self.core.roles.desktop)
                            .label("services.desktop — Interactive Graphical Seat (rio + vdbar + acme)")
                            .on_click(cx.listener(|this, _checked, win, cx| {
                                this.core.roles.desktop = !this.core.roles.desktop;
                                this.core.regenerate_or_patch_nix();
                                this.sync_editor_from_core(win, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("chk-r9sl")
                            .checked(self.core.roles.r9sl)
                            .label("services.r9sl — #V Linux Wayland MicroVM (/n/linux)")
                            .on_click(cx.listener(|this, _checked, win, cx| {
                                this.core.roles.r9sl = !this.core.roles.r9sl;
                                this.core.regenerate_or_patch_nix();
                                this.sync_editor_from_core(win, cx);
                                cx.notify();
                            })),
                    );

                for w in self.core.role_warnings() {
                    pane = pane.child(
                        div()
                            .p(px(10.0))
                            .rounded(px(6.0))
                            .bg(rgb(0x332700))
                            .text_color(rgb(0xf0c674))
                            .child(w),
                    );
                }
                pane
            }

            WizardStep::StoragePlan => {
                let mut pane = div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(div().text_size(px(20.0)).child("Declarative 8 KiB-Aligned Storage Layout"))
                    .child(
                        Checkbox::new("chk-ephemeral")
                            .checked(self.core.ephemeral_diskless)
                            .label("Diskless Stateless Worker (`boot.nvram.partition = \"ram-ephemeral\"`)")
                            .on_click(cx.listener(|this, _c, win, cx| {
                                this.core.ephemeral_diskless = !this.core.ephemeral_diskless;
                                this.core.regenerate_or_patch_nix();
                                this.sync_editor_from_core(win, cx);
                                cx.notify();
                            })),
                    );

                for (idx, disk) in self.core.hw.disks.iter().enumerate() {
                    let active =
                        self.core.selected_disk_idx == Some(idx) && !self.core.ephemeral_diskless;
                    pane = pane.child(
                        div()
                            .p(px(12.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(if active { rgb(0x58a6ff) } else { rgb(0x30363d) })
                            .child(format!(
                                "{} — {} ({} GiB)",
                                disk.dev_dir,
                                disk.model,
                                disk.total_bytes / (1024 * 1024 * 1024)
                            ))
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(move |this, _evt, win, cx| {
                                    this.core.selected_disk_idx = Some(idx);
                                    this.core.ephemeral_diskless = false;
                                    this.core.regenerate_or_patch_nix();
                                    this.sync_editor_from_core(win, cx);
                                    cx.notify();
                                }),
                            ),
                    );
                }

                for p in self.core.planned_partitions() {
                    pane = pane.child(
                        div().text_color(rgb(0x8b949e)).child(format!(
                            "  • {:<10}  offset {:<12}  size {} MiB",
                            p.name,
                            p.start_byte,
                            p.size_bytes / (1024 * 1024)
                        )),
                    );
                }
                pane
            }

            WizardStep::ReviewAndEditNix => div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .gap(px(8.0))
                                .child(
                                    Button::new("tab-cfg")
                                        .label("/cfg/r9/configuration.nix (Editable)")
                                        .on_click(cx.listener(|this, _evt, win, cx| {
                                            this.active_tab = NixFileTab::ConfigurationNix;
                                            this.sync_editor_from_core(win, cx);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("tab-hw")
                                        .label("/cfg/r9/hardware.nix")
                                        .on_click(cx.listener(|this, _evt, win, cx| {
                                            this.active_tab = NixFileTab::HardwareNix;
                                            this.sync_editor_from_core(win, cx);
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            Button::new("btn-reset-nix")
                                .label("Reset to Clean Preset")
                                .on_click(cx.listener(|this, _evt, win, cx| {
                                    this.core.user_customized_nix = false;
                                    this.core.regenerate_or_patch_nix();
                                    this.sync_editor_from_core(win, cx);
                                    cx.notify();
                                })),
                        ),
                )
                .child(div().flex_1().min_h(px(380.0)).child(TextInput::new(&self.nix_editor))),

            WizardStep::CommitInstall => {
                let mut pane = div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(div().text_size(px(20.0)).child("Commit Nix State & Realize Node"))
                    .child(
                        "Clicking `Commit .nix & Run r9-rebuild install` writes `/cfg/r9/{hardware,configuration}.nix`, \
                         partitions target storage, seals `r9nvram` (ChaCha20 + Keyed BLAKE3), compiles `gen-0001`, \
                         and updates `9fat/plan9.ini`.",
                    );

                for line in &self.install_logs {
                    pane = pane.child(
                        div()
                            .text_color(rgb(0x7ee787))
                            .child(line.clone()),
                    );
                }
                pane
            }
        }
    }
}

pub fn run_gui_wizard(core: WizardCore) -> Result<(), String> {
    let platform =
        Rc::new(r9_gpui::R9Platform::new("r9-inst").map_err(|e| format!("#G init failed: {e}"))?);

    Application::with_platform(platform).run(move |cx: &mut App| {
        gpui_kit::init(cx);
        let _ = cx.open_window(WindowOptions::default(), move |window, cx| {
            cx.new(|cx| InstallerGuiView::new(core, window, cx))
        });
    });
    Ok(())
}
```

---

## 9. Auto-Detecting Entry Point (`src/main.rs`)

`main.rs` wires the hardware prober, passive `[ff02::9:9]!9999` `MeshBeaconV1` listener, and automatic `#G` $\rightarrow$ `/dev/cons` fallback together, plus a `--dump-preset <1a|1b|join>` mode used by `cargo xtask` verification gates to synthesize and cross-check configurations headlessly.

```rust
// sys/src/cmd/inst/src/main.rs
#![forbid(unsafe_code)]

mod discovery;
mod pairing;
mod probe;
mod tui;
mod wizard;

#[cfg(feature = "gpui-frontend")]
mod gui;

use std::env;
use std::io::Write;
use std::process::ExitCode;

use crate::discovery::DiscoveryTable;
use crate::probe::probe_system_hardware;
use crate::wizard::{TopologyChoice, WizardCore};

fn main() -> ExitCode {
    if let Err(e) = run_installer() {
        let _ = writeln!(std::io::stderr(), "inst: {e}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

fn run_installer() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let force_tui = args.iter().any(|a| a == "--tui");

    let hw = probe_system_hardware();
    let discovery = DiscoveryTable::new();

    // Non-interactive preset synthesizer for CI / `xtask` / `nixos-generate-config` style usage
    if let Some(pos) = args.iter().position(|a| a == "--dump-preset") {
        let mode_str = args.get(pos + 1).map(String::as_str).unwrap_or("1b");
        let mut core = WizardCore::new(hw, discovery);
        let choice = match mode_str {
            "1a" | "company-seed" => TopologyChoice::CompanySeedDa,
            "1b" | "standalone" => TopologyChoice::StandaloneFullNode,
            "2" | "join" => TopologyChoice::JoinExistingDomain,
            other => return Err(format!("unknown --dump-preset '{other}' (use 1a, 1b, or join)")),
        };
        core.apply_topology_preset(choice);
        println!("{}", core.config_nix_buf);
        return Ok(());
    }

    discovery.spawn_background_listener();
    let mut core = WizardCore::new(hw, discovery);

    #[cfg(feature = "gpui-frontend")]
    if !force_tui && core.hw.has_venus_gpu {
        if gui::run_gui_wizard(core).is_ok() {
            return Ok(());
        }
        // If `#G` context open failed at runtime, fall through seamlessly to `/dev/cons` TUI!
        let hw_retry = probe_system_hardware();
        let disc_retry = DiscoveryTable::new();
        disc_retry.spawn_background_listener();
        core = WizardCore::new(hw_retry, disc_retry);
    }

    tui::run_tui_wizard(&mut core)
}
```

---

## 10. Trilogy End-to-End Verification Matrix (`xtask` & `gates/`)

With all four specifications in `docs/` complete, the declarative installer and fleet configuration stack is verified symmetrically across `x86_64` (`q35`) and `aarch64` (`virt`) via four deterministic gates:

| Gate ID | Target Command | What It Verifies (`--repeat 2` on `x86_64` & `aarch64`) |
| :--- | :--- | :--- |
| **`GATE_NIX_UNIT`** | `cargo test -p r9-nixcfg -p r9-rebuild -p inst` | Pure-Rust `rnix` evaluation, `mkIf`/`mkDefault`/`mkForce`, cycle traps, lossless `rowan` comment-preserving CST patching, 208B `MeshBeaconV1` safe parser, 8-hex BLAKE3 SAS vector parity, and `r9nvram` ChaCha20-BLAKE3 MAC tamper rejection. |
| **`GATE_INST_TUI`** | `cargo xtask boot-test --gate inst-tui` | Drives `cmd/inst --tui` over QEMU UART (`COM1` / `PL011`), selects Scenario 1B (`standalone`), edits a comment + `services.gpu.enable = true;` in Step 5, runs `r9-rebuild install`, cold-reboots from `9fat/plan9.ini` `[gen0001]`, unseals `r9nvram`, and confirms `/srv/r9-sup.ctl` reports all units `stable`. |
| **`GATE_INST_GPUI`** | `cargo xtask boot-test --gate inst-gpui` | Boots live ISO with `#G` VirtIO-GPU Venus active, launches `cmd/inst` in `r9-gpui` mode, renders the `gpui-kit` `syntect`-highlighted `.nix` editor onto `#G0` scanout, verifies non-blank Venus fence completion, and validates `--dump-preset 1a|1b|join` against `nix eval`. |
| **`GATE_FLEET_12VM`** | `cargo xtask test-nixcfg-fleet` (`minimega` + `r9-cc`) | `da01` installs Scenario 1A; 11 peer VMs (`fossil01`, `venti01..03`, `cpu01..05`, `term01..02`) join via Scenario 2 `r9join://` tokens; pushing an intentionally broken route to `/n/dom/acme.r9/nodes/cpu02.nix` wakes `cpu02`'s `QTLEASED` agent, triggers `r9-rebuild test --revert-after 15`, fails `/n/dom/acme.r9/revoked.roar` probe, and auto-reverts `cpu02` to `gen-0001` cleanly. |

---

## 11. Complete Trilogy Document Index (`docs/`)

1. **`docs/r9-nixcfg-rebuild-plan.md` (`PLAN-NIXCFG-01`)** — Master architecture, Nix language subset, full option reference (`system`, `boot`, `networking`, `mesh`, `services`, `users`), and cross-role invariants.
2. **`docs/r9-nixcfg-crate-design.md` (`PLAN-NIXCFG-02`)** — `sys/src/lib/r9-nixcfg/` (`rnix` CST parser, demand-driven fixed-point module merger, `NodeSpec` validator, and lossless `rowan` CST emitter).
3. **`docs/r9-rebuild-cmd-design.md` (`PLAN-NIXCFG-03`)** — `sys/src/cmd/r9-rebuild/` (dual-slot A/B ChaCha20-BLAKE3 `r9nvram` vault, offline-frozen `gen-NNNN` compiler, $\le 96$B `argv` enforcer, `/srv/r9-sup.ctl` zero-downtime supervisor, and `QTLEASED` fleet pull agent).
4. **`docs/r9-inst-cmd-design.md` (`PLAN-NIXCFG-04`)** — `sys/src/cmd/inst/` (dual-mode `/dev/cons` TUI + `r9-gpui` graphical wizard, 8 KiB-aligned disk planner, passive 208B `MeshBeaconV1` discovery, live BLAKE3 SAS pairing, and editable `.nix` code preview).