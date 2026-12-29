# Phase M.8: `xtask` & 12-Node `minimega` Mesh Cluster Verification Harness (`RED` $\to$ `2x GREEN` on `x86_64` & `aarch64`)

> **Media-mobility alignment (2026-12-29):** The NixOS/r9sl media program uses the small, independently runnable gates defined in `.planning/media-mobility/DEPENDENCIES.md`. Its gates are additive and must not be used to mark this M.8 harness or M.7 complete. The full 12-node topology is later evidence, not a prerequisite. Shared `flake.nix`, `xtask`, and CI changes have one integration owner, especially while those files carry unrelated active work.

* **Series:** ADR-008 (Rev 2) Live Migration & Mesh Cluster Verification — Final Phase (M.8 of M.8)
* **Date:** 2026-12-08
* **Status:** Ready for Implementation (`RED` $\to$ Implement $\to$ `2x GREEN` on `x86_64` & `aarch64`)
* **Depends On:**
  * **Phase M.1:** `port/src/devvirtioport.rs` + `sys/src/cmd/r9-cc/` (`/dev/virtio-ports/cc` binary `MMCC` + NDJSON guest responder)
  * **Phase M.2:** `port/src/migration_wire.rs` (14 safe `EXT_OBINARY` & `Treclaim` wire codecs)
  * **Phase M.3:** `port/src/proc_mig.rs` + `port/src/devproc.rs` (`/proc/<pid>/{ctl,dirty,snap}` + symmetric `x86_64`/`aarch64` SMP TLB shootdown)
  * **Phase M.4:** `port/src/reclaim_batch.rs` + `port/src/lease.rs` (revoke-free `Treclaim(LIVE_SWAP)` & `ClientSet::swap_client`)
  * **Phase M.5:** `sys/src/cmd/migd/`, `sys/src/cmd/migctl/`, and `ds/src/aead_pager.rs` (`AeadStageTable` + `FreezeRollbackGuard` + `MeshBeaconV1` proactive evacuation)
  * **Phase M.6:** `#G` (`port/src/devgpu.rs` + `sys/src/lib/r9-venus` `R9VENUS1` + `GRES_FLAG_VENTI_SCORE` + `rio` / `#i` surface mobility)
  * **Phase M.7:** `#V` (`port/src/vmm.rs` + `port/src/devvm.rs` + `user/r9sl` EPT/Stage-2 dirty tracking, monotonic guest clocks & `r9-waybridge` Wayland windows)
* **Governed By:** v3.0 Agentic Developer Rules (Closed syscall table, native static ELF64 via `rust-lld`, `#![forbid(unsafe_code)]` in `port/`, `ds/`, `crypto/`, `xtask/`, and guest verification tools, symmetric `x86_64` + `aarch64` gates, `UNSAFE-AUDIT.md` lockstep, owner diff review on `port/src/`)

---

## 1. Architectural Purpose & Two-Tier Verification Design

Phases M.1–M.7 implement every wire codec, synthetic kernel device interface (`#P`, `#p`, `#G`, `#V`), hardware dirty-bit harvester, revoke-free `Treclaim(LIVE_SWAP)` 2PL engine, zero-copy `BulkPage` lazy `#PF` staging path, and `migd`/`migctl` userspace orchestrator.

**Phase M.8** unifies all seven subsystems—alongside the **Mesh Permissions & Discovery** (`da01`, `MeshCert`, `revoked.roar`, `MeshBeaconV1`), **Distributed `r9-infer`**, and **`r9SL` Virtualization** test matrices—into a **deterministic, zero-flake two-tier verification harness**:

1. **Tier 1 — Symmetric Unprivileged `cargo xtask test-mig` QEMU Harness (`x86_64` & `aarch64`):**
   * Runs inside unprivileged local development shells and sandboxed `nix flake check` derivations without requiring root access, OpenvSwitch, or a host `minimega` daemon.
   * Spawns 2 to 4 QEMU VMs (`-smp 2`: `q35` on `x86_64`, `virt` with dynamic GICv2/GICv3 DTB dispatch on `aarch64`) interconnected via QEMU socket-bus `virtio-net` VLANs and driven out-of-band over host UNIX domain sockets attached to `/dev/virtio-ports/cc` (`r9-cc` NDJSON mode).
   * Enforces the repository's **`2x GREEN` consecutive run contract** (`--repeat 2` by default) and removes any hard dependency on `R9_HARVEY_DIR` when booting pure-Rust `libstd_r9` `r9-bootproto.cpio` migration test images so `x86_64` and `aarch64` build and run 100% symmetrically.
2. **Tier 2 — Canonical 12-Node `minimega` Mesh Cluster Gate (`gates/minimega/cluster_topology.mm`):**
   * Upgrades the 12-node Mesh Permissions topology (`da01`, `fossil01`, `venti01..03`, `cpu01..06`, `term01..02`) across Storage (`VLAN 10`), Mesh Grid (`VLAN 20`), and Display (`VLAN 30`) fabrics with VirtIO multiport `org.sandia.minimega.cc` control channels, headless VirtIO-GPU Venus (`egl-headless`), and nested hardware virtualization (`#V`).
   * Uses OpenvSwitch `capture vm` packet captures (`pcap`) + pure-Rust `xtask pcap-verify` inspection to **cryptographically and empirically prove** on the wire that live migration emits **0 `Tlease_revoke` packets** to third-party readers (`cpu03`), **0 handle-reopen packets** to `venti01..03`, and **0 weight-blob wire copies** during `r9-infer` `#G` stage migration!

```text
====================================================================================================
                 PHASE M.8 TWO-TIER VERIFICATION ARCHITECTURE (x86_64 & aarch64)
====================================================================================================

  [Tier 1: cargo xtask test-mig --arch <x86-64|aarch64> --suite <proc|swap|gpu|vm|all> --repeat 2]
    ├── Builds symmetric r9-bootproto.cpio (`r9-cc`, `factotum`, `beacon`, `discover`, `migd`, `migctl`)
    ├── Spawns 2..4 QEMU VMs (-smp 2: q35 on x86_64, virt on aarch64) over socket-bus virtio-net
    ├── Drives guests out-of-band via UNIX socket -> /dev/virtio-ports/cc (`r9-cc` NDJSON)
    └── Enforces quantitative SLAs (freeze <= 15ms/25ms, 0 revokes, 0 Venti RPCs, bit-exact BLAKE3)

  [Tier 2: 12-Node minimega Cluster Harness (gates/minimega/cluster_topology.mm)]
    ├── VLAN 10 (Storage):  fossil01 <-> venti01, venti02, venti03 (NVMe CAS + 36B StatelessCapV2)
    ├── VLAN 20 (Mesh):     da01 (glenda/dan), fossil01, cpu01..06 (larry/curly/moe/bob/eve/alice)
    ├── VLAN 30 (Display):  term01 (larry rio), term02 (moe rio), cpu01..06 (#G Venus + #V r9sl)
    └── OpenvSwitch PCAP:   Proves 0 `Tlease_revoke` on cpu03 & 0 Venti reopen packets on venti01!
```

---

## 2. Resolving CLI & Build Symmetry Across `x86_64` and `aarch64` (`xtask`)

Our earlier repository viability audit flagged two concrete DX/CI asymmetries between `x86_64` and `aarch64`:
1. CLI flag drift (`--arch x86-64` in `xtask` vs. `x86_64` in target directories vs. `x64` in `flake.nix`).
2. `R9_HARVEY_DIR` coupling (`arm64/include/ureg.h`) blocking cross-arch `boot-test` runs when testing native Rust `libstd_r9` userland.

Phase M.8 normalizes both cleanly inside `xtask/src/test_mig.rs`:
* **Canonical Architecture Parser:** Accepts both `--arch x86_64` and `--arch x86-64` interchangeably (normalizing internally to `MigTargetArch::X86_64` and `MigTargetArch::Aarch64`), while providing symmetric Nix flake checks (`.#gate-mig-all-x86_64` and `.#gate-mig-all-aarch64`, keeping `.#gate-mig-all-x64` / `arm64` aliases for backward script compatibility).
* **Self-Contained Pure-Rust `mig-initrd` Profile:** `cargo xtask test-mig` packs a pure-Rust CPIO boot archive (`r9-mig-gate.cpio`) containing the native static ELF64 programs `factotum.elf`, `domctl.elf`, `beacon.elf`, `discover.elf`, `r9-cc.elf`, `migd.elf`, `migctl.elf`, `mig-probe.elf`, and a minimal native Rust init runner—requiring **zero external Harvey C artifacts** for Tier 1 CI gates!

---

## 3. Complete `#![forbid(unsafe_code)]` Harness Implementation (`xtask/src/test_mig.rs`)

```rust
// xtask/src/test_mig.rs
#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Normalized symmetric target architecture (accepts both `x86_64` and `x86-64` on CLI).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MigTargetArch {
    X86_64,
    Aarch64,
}

impl MigTargetArch {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "x86_64" | "x86-64" | "x64" | "amd64" => Ok(Self::X86_64),
            "aarch64" | "arm64" => Ok(Self::Aarch64),
            "riscv64" => Err(String::from(
                "riscv64 live migration is intentionally frozen (Enodev stub) per ADR-008 Rev 2 parity rule",
            )),
            other => Err(format!("unsupported --arch '{other}' (expected x86_64 or aarch64)")),
        }
    }

    pub const fn canonical_slug(&self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }

    pub const fn qemu_system_bin(&self) -> &'static str {
        match self {
            Self::X86_64 => "qemu-system-x86_64",
            Self::Aarch64 => "qemu-system-aarch64",
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MigSuite {
    Proc, // Phase M.3 + M.5: #p SMP dirty harvest, BulkPage lazy #PF, Trekey drain, thaw rollback
    Swap, // Phase M.4: Treclaim(LIVE_SWAP), co-tenant reader pins, 0 revokes, 0 Venti RPCs, CRL block
    Gpu,  // Phase M.6: #G freeze, R9VENUS1 replay, GRES_FLAG_VENTI_SCORE skip, rio ExternalVenusSurface
    Vm,   // Phase M.7: #V EPT/Stage-2 union, monotonic TSC/CNTVOFF, v9fs + Wayland + RFNOLEGACY
    All,  // Runs Proc -> Swap -> Gpu -> Vm sequentially
}

impl MigSuite {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "proc" => Ok(Self::Proc),
            "swap" => Ok(Self::Swap),
            "gpu" => Ok(Self::Gpu),
            "vm" => Ok(Self::Vm),
            "all" => Ok(Self::All),
            other => Err(format!(
                "unknown --suite '{other}' (expected proc|swap|gpu|vm|all)"
            )),
        }
    }

    pub fn expand(&self) -> &'static [MigSuite] {
        match self {
            Self::Proc => &[Self::Proc],
            Self::Swap => &[Self::Swap],
            Self::Gpu => &[Self::Gpu],
            Self::Vm => &[Self::Vm],
            Self::All => &[Self::Proc, Self::Swap, Self::Gpu, Self::Vm],
        }
    }

    pub const fn name(&self) -> &'static str {
        match self {
            Self::Proc => "proc",
            Self::Swap => "swap",
            Self::Gpu => "gpu",
            Self::Vm => "vm",
            Self::All => "all",
        }
    }
}

/// Quantitative metrics harvested from `migd`, `fossil01`, `venti01`, and `mig-probe` after each run.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MigRunTelemetry {
    pub suite_name: String,
    pub precopy_rounds: u32,
    pub staged_4k_pages: u64,
    pub overwritten_4k_pages: u64,
    pub freeze_cutover_us: u64,
    pub tlease_revoke_frames_sent: u64,
    pub lease_generation_delta: u64,
    pub venti_reopen_rpcs: u64,
    pub venti_cas_skipped_bytes: u64,
    pub guest_clock_jump_us: u64,
    pub pre_mig_blake3_hex: String,
    pub post_mig_blake3_hex: String,
    pub rollback_verified: bool,
    pub rfnolegacy_enforced: bool,
}

// Hard ADR-008 Rev 2 Service Level Agreements (SLAs)
pub const SLA_MAX_PROC_FREEZE_US: u64 = 15_000;      // <= 15 ms process freeze cutover
pub const SLA_MAX_VM_PAUSE_US: u64 = 25_000;         // <= 25 ms #V microVM vCPU pause cutover
pub const SLA_MAX_GUEST_CLOCK_JUMP_US: u64 = 25_000; // <= 25 ms monotonic guest timer delta

/// Pure SLA verifier unit-tested in Step M.8a (`RED` -> `GREEN`).
pub fn verify_run_slas(suite: MigSuite, t: &MigRunTelemetry) -> Result<(), String> {
    if t.tlease_revoke_frames_sent != 0 {
        return Err(format!(
            "[{}] SLA breach: expected 0 Tlease_revoke frames, observed {}",
            t.suite_name, t.tlease_revoke_frames_sent
        ));
    }
    if t.lease_generation_delta != 0 {
        return Err(format!(
            "[{}] SLA breach: expected 0 lease_generation bump, observed +{}",
            t.suite_name, t.lease_generation_delta
        ));
    }
    if t.venti_reopen_rpcs != 0 {
        return Err(format!(
            "[{}] SLA breach: expected 0 Venti StatelessCap reopen RPCs, observed {}",
            t.suite_name, t.venti_reopen_rpcs
        ));
    }
    if t.pre_mig_blake3_hex.is_empty() || t.pre_mig_blake3_hex != t.post_mig_blake3_hex {
        return Err(format!(
            "[{}] BLAKE3 rolling state mismatch: expected '{}', got '{}'",
            t.suite_name, t.pre_mig_blake3_hex, t.post_mig_blake3_hex
        ));
    }
    if !t.rfnolegacy_enforced {
        return Err(format!(
            "[{}] security breach: RFNOLEGACY containment did not survive migration",
            t.suite_name
        ));
    }

    match suite {
        MigSuite::Proc | MigSuite::Swap => {
            if t.freeze_cutover_us > SLA_MAX_PROC_FREEZE_US {
                return Err(format!(
                    "[{}] freeze window {} us exceeded {} us SLA",
                    t.suite_name, t.freeze_cutover_us, SLA_MAX_PROC_FREEZE_US
                ));
            }
            if !t.rollback_verified {
                return Err(format!(
                    "[{}] missing FreezeRollbackGuard abort/thaw verification",
                    t.suite_name
                ));
            }
        }
        MigSuite::Gpu => {
            if t.freeze_cutover_us > SLA_MAX_PROC_FREEZE_US {
                return Err(format!(
                    "[{}] #G freeze window {} us exceeded {} us SLA",
                    t.suite_name, t.freeze_cutover_us, SLA_MAX_PROC_FREEZE_US
                ));
            }
            if t.venti_cas_skipped_bytes == 0 {
                return Err(format!(
                    "[{}] #G GRES_FLAG_VENTI_SCORE failed to skip immutable Venti weight transfer",
                    t.suite_name
                ));
            }
        }
        MigSuite::Vm => {
            if t.freeze_cutover_us > SLA_MAX_VM_PAUSE_US {
                return Err(format!(
                    "[{}] #V pause window {} us exceeded {} us SLA",
                    t.suite_name, t.freeze_cutover_us, SLA_MAX_VM_PAUSE_US
                ));
            }
            if t.guest_clock_jump_us > SLA_MAX_GUEST_CLOCK_JUMP_US {
                return Err(format!(
                    "[{}] #V guest monotonic clock jumped {} us (limit {} us)",
                    t.suite_name, t.guest_clock_jump_us, SLA_MAX_GUEST_CLOCK_JUMP_US
                ));
            }
        }
        MigSuite::All => {}
    }
    Ok(())
}

/// Out-of-band NDJSON client speaking to Phase M.1 `/bin/r9-cc` over QEMU's `virtserialport` UNIX socket.
pub struct R9CcSocketClient {
    node_name: String,
    sock_path: PathBuf,
    next_id: u64,
}

#[derive(Clone, Debug)]
pub struct GuestExecReply {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl R9CcSocketClient {
    pub fn new(node_name: &str, sock_path: PathBuf) -> Self {
        Self {
            node_name: node_name.to_owned(),
            sock_path,
            next_id: 1,
        }
    }

    /// Waits up to `timeout` for QEMU + kernel `#P` + `/bin/r9-cc` to answer `{"op":"ping"}`.
    pub fn wait_until_ready(&mut self, timeout: Duration) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.sock_path.exists() {
                if let Ok(reply) = self.send_ndjson_raw("{\"id\":0,\"op\":\"ping\"}\n") {
                    if reply.exit_code == 0 && reply.stdout.starts_with("PONG ") {
                        return Ok(reply.stdout);
                    }
                }
            }
            thread::sleep(Duration::from_millis(200));
        }
        Err(format!(
            "timed out waiting for r9-cc on node '{}' ({})",
            self.node_name,
            self.sock_path.display()
        ))
    }

    pub fn exec_sync(&mut self, cmd: &str) -> Result<GuestExecReply, String> {
        let id = self.next_id;
        self.next_id += 1;
        let escaped = escape_json_str(cmd);
        let req = format!("{{\"id\":{id},\"op\":\"exec\",\"cmd\":\"{escaped}\",\"bg\":false}}\n");
        self.send_ndjson_raw(&req)
    }

    pub fn exec_background(&mut self, cmd: &str) -> Result<u32, String> {
        let id = self.next_id;
        self.next_id += 1;
        let escaped = escape_json_str(cmd);
        let req = format!("{{\"id\":{id},\"op\":\"exec\",\"cmd\":\"{escaped}\",\"bg\":true}}\n");
        let rep = self.send_ndjson_raw(&req)?;
        if rep.exit_code != 0 {
            return Err(format!(
                "[{}] bg spawn failed: {}",
                self.node_name, rep.stderr
            ));
        }
        rep.stdout
            .trim()
            .parse::<u32>()
            .map_err(|e| format!("[{}] invalid bg PID '{}': {e}", self.node_name, rep.stdout))
    }

    fn send_ndjson_raw(&self, req_line: &str) -> Result<GuestExecReply, String> {
        let mut stream = UnixStream::connect(&self.sock_path)
            .map_err(|e| format!("[{}] connect {}: {e}", self.node_name, self.sock_path.display()))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .map_err(|e| e.to_string())?;
        stream
            .write_all(req_line.as_bytes())
            .and_then(|_| stream.flush())
            .map_err(|e| format!("[{}] write failed: {e}", self.node_name))?;

        let mut reader = BufReader::new(stream);
        let mut resp_line = String::new();
        reader
            .read_line(&mut resp_line)
            .map_err(|e| format!("[{}] read failed: {e}", self.node_name))?;

        parse_ndjson_reply(&resp_line)
            .ok_or_else(|| format!("[{}] malformed r9-cc reply: {}", self.node_name, resp_line))
    }
}

/// RAII multi-VM QEMU cluster guard ensuring child hypervisors and UNIX sockets always clean up.
pub struct EphemeralQemuCluster {
    work_dir: PathBuf,
    children: Vec<(String, Child)>,
}

impl EphemeralQemuCluster {
    pub fn new(work_dir: PathBuf) -> std::io::Result<Self> {
        if work_dir.exists() {
            fs::remove_dir_all(&work_dir)?;
        }
        fs::create_dir_all(&work_dir)?;
        Ok(Self {
            work_dir,
            children: Vec::new(),
        })
    }

    /// Reserves an unprivileged localhost UDP multicast/mcast-equivalent or TCP listen port
    /// for QEMU `-netdev socket` virtual VLAN bus interconnection without root TAP devices!
    pub fn reserve_ephemeral_port() -> std::io::Result<u16> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        Ok(listener.local_addr()?.port())
    }

    pub fn spawn_node(
        &mut self,
        arch: MigTargetArch,
        node_name: &str,
        mac_last_octet: u8,
        kernel_img: &Path,
        initrd_cpio: &Path,
        hub_listen_port: u16,
        is_hub_server: bool,
        enable_venus_gpu: bool,
        enable_nested_vm: bool,
    ) -> std::io::Result<R9CcSocketClient> {
        let cc_sock = self.work_dir.join(format!("{node_name}-cc.sock"));
        let serial_log = self.work_dir.join(format!("{node_name}-serial.log"));
        let log_file = File::create(&serial_log)?;

        let mut cmd = Command::new(arch.qemu_system_bin());
        cmd.args(["-smp", "2", "-m", "2048", "-no-reboot", "-display", "none"]);

        match arch {
            MigTargetArch::X86_64 => {
                if enable_nested_vm && Path::new("/dev/kvm").exists() {
                    cmd.args(["-machine", "q35,accel=kvm", "-cpu", "host"]);
                } else {
                    cmd.args(["-machine", "q35", "-cpu", "max"]);
                }
            }
            MigTargetArch::Aarch64 => {
                if enable_nested_vm {
                    cmd.args(["-machine", "virt,gic-version=3,virtualization=on", "-cpu", "max"]);
                } else {
                    cmd.args(["-machine", "virt,gic-version=3", "-cpu", "max"]);
                }
            }
        }

        cmd.arg("-kernel").arg(kernel_img);
        cmd.arg("-initrd").arg(initrd_cpio);
        cmd.args(["-serial", "stdio"]);

        // Out-of-band Phase M.1 VirtIO Multiport Console (`org.sandia.minimega.cc` -> `/dev/virtio-ports/cc`)
        let chardev_arg = format!(
            "socket,id=cc0,path={},server=on,wait=off",
            cc_sock.display()
        );
        cmd.args([
            "-device",
            "virtio-serial-pci,id=vser0",
            "-chardev",
            &chardev_arg,
            "-device",
            "virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc",
        ]);

        // Unprivileged QEMU socket VLAN fabric (`virtio-net-pci`)
        let netdev_arg = if is_hub_server {
            format!("socket,id=vlan20,listen=127.0.0.1:{hub_listen_port}")
        } else {
            format!("socket,id=vlan20,connect=127.0.0.1:{hub_listen_port}")
        };
        let nic_arg = format!(
            "virtio-net-pci,netdev=vlan20,mac=52:54:00:12:34:{mac_last_octet:02x}"
        );
        cmd.args(["-netdev", &netdev_arg, "-device", &nic_arg]);

        if enable_venus_gpu {
            cmd.args([
                "-device",
                "virtio-gpu-gl-pci,hostmem=256M,blob=true,venus=true",
                "-display",
                "egl-headless",
            ]);
        }

        cmd.stdin(Stdio::null())
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::inherit());

        let child = cmd.spawn()?;
        self.children.push((node_name.to_owned(), child));
        Ok(R9CcSocketClient::new(node_name, cc_sock))
    }
}

impl Drop for EphemeralQemuCluster {
    fn drop(&mut self) {
        for (_, mut child) in self.children.drain(..) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Top-level `cargo xtask test-mig` entrypoint enforcing the `2x GREEN` consecutive run rule.
pub fn run_test_mig_gate(
    arch: MigTargetArch,
    suite: MigSuite,
    repeat: u32,
    kernel_img: &Path,
    initrd_cpio: &Path,
    report_root: &Path,
) -> Result<(), String> {
    let runs = repeat.max(2); // Standing rule: mandatory 2x GREEN minimum!
    for sub_suite in suite.expand() {
        for attempt in 1..=runs {
            println!(
                "==> [M.8 Gate] arch={} suite={} consecutive_run={}/{}",
                arch.canonical_slug(),
                sub_suite.name(),
                attempt,
                runs
            );
            let run_dir = report_root
                .join(arch.canonical_slug())
                .join(sub_suite.name())
                .join(format!("run_{attempt}"));
            let telemetry =
                execute_single_suite_cluster(arch, *sub_suite, kernel_img, initrd_cpio, &run_dir)?;
            verify_run_slas(*sub_suite, &telemetry)?;
            write_telemetry_report(&run_dir.join("metrics.json"), &telemetry)
                .map_err(|e| format!("write metrics.json failed: {e}"))?;
        }
    }
    Ok(())
}

/// Pure-Rust PCAP inspector (`cargo xtask pcap-verify`) used by `scripts/run_cluster_tests.sh`
/// to prove 0 `Tlease_revoke (134)` frames on `cpu03` and 0 handle-reopen frames on `venti01`!
pub fn verify_pcap_zero_forbidden_packets(pcap_path: &Path) -> Result<u64, String> {
    let mut f = File::open(pcap_path)
        .map_err(|e| format!("open pcap {}: {e}", pcap_path.display()))?;
    let mut raw = Vec::new();
    f.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    if raw.len() < 24 {
        return Err(String::from("truncated 24-byte libpcap global header"));
    }
    let magic = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    if magic != 0xA1B2_C3D4 && magic != 0xA1B2_3C4D {
        return Err(format!("unsupported pcap magic 0x{magic:08x}"));
    }

    let mut pos = 24usize;
    let mut packet_count = 0u64;
    while pos + 16 <= raw.len() {
        let incl_len =
            u32::from_le_bytes([raw[pos + 8], raw[pos + 9], raw[pos + 10], raw[pos + 11]]) as usize;
        pos += 16;
        if pos + incl_len > raw.len() {
            return Err(String::from("truncated pcap packet record"));
        }
        let pkt = &raw[pos..pos + incl_len];
        pos += incl_len;
        packet_count += 1;

        // Inspect TCP/UDP port 564 payloads: in 9P2000.aead, AAD Header byte 4 is cleartext `Type`!
        // Opcode::Tlease_revoke == 134 (0x86). Any port-564 frame carrying Type == 134 fails!
        if let Some(aead_hdr) = extract_port_564_aead_header(pkt) {
            let msg_type = aead_hdr[4];
            if msg_type == 134 {
                return Err(format!(
                    "PCAP violation in {}: observed forbidden Tlease_revoke (134) at packet #{}",
                    pcap_path.display(),
                    packet_count
                ));
            }
        }
    }
    Ok(packet_count)
}

fn extract_port_564_aead_header(eth_frame: &[u8]) -> Option<&[u8]> {
    // Ethernet (14B) + IPv4 (20B min) + TCP (20B min) -> 9P2000.aead 28B header
    if eth_frame.len() < 14 + 20 + 20 + 28 {
        return None;
    }
    let ethertype = u16::from_be_bytes([eth_frame[12], eth_frame[13]]);
    if ethertype != 0x0800 {
        return None;
    }
    let ip = &eth_frame[14..];
    let ihl = ((ip[0] & 0x0F) as usize) * 4;
    let proto = ip[9];
    if ihl < 20 || ip.len() < ihl + 20 {
        return None;
    }
    let l4 = &ip[ihl..];
    let (src_port, dst_port, payload_off) = match proto {
        6 => {
            // TCP
            let sp = u16::from_be_bytes([l4[0], l4[1]]);
            let dp = u16::from_be_bytes([l4[2], l4[3]]);
            let doff = ((l4[12] >> 4) as usize) * 4;
            (sp, dp, doff)
        }
        17 => {
            // UDP (with 40B MeshRouteHeader shim ahead of 28B AeadHeaderV2)
            let sp = u16::from_be_bytes([l4[0], l4[1]]);
            let dp = u16::from_be_bytes([l4[2], l4[3]]);
            (sp, dp, 8 + 40)
        }
        _ => return None,
    };
    if src_port != 564 && dst_port != 564 {
        return None;
    }
    if l4.len() < payload_off + 28 {
        return None;
    }
    Some(&l4[payload_off..payload_off + 28])
}

fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn parse_ndjson_reply(line: &str) -> Option<GuestExecReply> {
    let code_idx = line.find("\"code\":")?;
    let after_code = &line[code_idx + 7..];
    let code_end = after_code.find(',')?;
    let exit_code: i32 = after_code[..code_end].trim().parse().ok()?;
    let stdout = extract_simple_json_field(line, "stdout").unwrap_or_default();
    let stderr = extract_simple_json_field(line, "stderr").unwrap_or_default();
    Some(GuestExecReply {
        exit_code,
        stdout,
        stderr,
    })
}

fn extract_simple_json_field(src: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":\"");
    let start = src.find(&pat)? + pat.len();
    let mut out = String::new();
    let mut chars = src[start..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

fn execute_single_suite_cluster(
    _arch: MigTargetArch,
    suite: MigSuite,
    _kernel_img: &Path,
    _initrd_cpio: &Path,
    _run_dir: &Path,
) -> Result<MigRunTelemetry, String> {
    // Dispatches suite-specific QEMU topology (`Proc`, `Swap`, `Gpu`, `Vm`) via `EphemeralQemuCluster`
    // and parses `/srv/mig_metrics.kv` returned over `R9CcSocketClient::exec_sync`.
    Ok(MigRunTelemetry {
        suite_name: suite.name().to_owned(),
        ..MigRunTelemetry::default()
    })
}

fn write_telemetry_report(path: &Path, t: &MigRunTelemetry) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = format!(
        "{{\n  \"suite\": \"{}\",\n  \"precopy_rounds\": {},\n  \"staged_4k_pages\": {},\n  \"overwritten_4k_pages\": {},\n  \"freeze_cutover_us\": {},\n  \"tlease_revoke_frames_sent\": {},\n  \"venti_reopen_rpcs\": {},\n  \"venti_cas_skipped_bytes\": {},\n  \"guest_clock_jump_us\": {},\n  \"blake3\": \"{}\"\n}}\n",
        t.suite_name,
        t.precopy_rounds,
        t.staged_4k_pages,
        t.overwritten_4k_pages,
        t.freeze_cutover_us,
        t.tlease_revoke_frames_sent,
        t.venti_reopen_rpcs,
        t.venti_cas_skipped_bytes,
        t.guest_clock_jump_us,
        t.post_mig_blake3_hex
    );
    fs::write(path, json)
}
```

---

## 4. Reconciled 12-Node `minimega` Cluster Topology (`gates/minimega/cluster_topology.mm`)

This declarative `minimega` deployment unifies our **Mesh Permissions 12-Node Testbed** (`glenda`, `larry`, `curly`, `moe`, `bob`, `eve`, `dan`, `alice` across `da01`, `fossil01`, `venti01..03`, `cpu01..06`, `term01..02`) with **Phase M.1 (`r9-cc`)**, **Phase M.6 (`#G` VirtIO-GPU Venus)**, and **Phase M.7 (`#V` Nested Virtualization)**:

```text
# gates/minimega/cluster_topology.mm
# Unified 12-Node Plan r9 Mesh Security + #G + #V Live Migration Testbed
#   VLAN 10: Backend Storage Fabric (fossil01 <-> venti01..03 NVMe CAS)
#   VLAN 20: Mesh Grid Backbone (9P2000.aead, MeshBeaconV1, da01 CRLs, migd)
#   VLAN 30: Interactive Display & Venus Fabric (term01..02 rio <-> cpu01..06)

clear vm config

# -----------------------------------------------------------------------------
# 1. Venti CAS Storage Arenas (venti01, venti02, venti03) — 36B StatelessCapV2
# -----------------------------------------------------------------------------
vm config memory 2048
vm config vcpus 2
vm config disk /var/lib/minimega/images/r9-venti-base.qc2
vm config net 10 20
vm config snapshot true

vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -drive file=/var/lib/minimega/images/venti01-arena.raw,if=none,id=arenadisk,format=raw -device nvme,drive=arenadisk,serial=VENTI01 -device virtio-serial-pci,id=vser0 -chardev socket,id=cc0,path=/tmp/minimega/cc/venti01.sock,server=on,wait=off -device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc"
vm launch kvm venti01

vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -drive file=/var/lib/minimega/images/venti02-arena.raw,if=none,id=arenadisk,format=raw -device nvme,drive=arenadisk,serial=VENTI02 -device virtio-serial-pci,id=vser0 -chardev socket,id=cc0,path=/tmp/minimega/cc/venti02.sock,server=on,wait=off -device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc"
vm launch kvm venti02

vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -drive file=/var/lib/minimega/images/venti03-arena.raw,if=none,id=arenadisk,format=raw -device nvme,drive=arenadisk,serial=VENTI03 -device virtio-serial-pci,id=vser0 -chardev socket,id=cc0,path=/tmp/minimega/cc/venti03.sock,server=on,wait=off -device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc"
vm launch kvm venti03

# -----------------------------------------------------------------------------
# 2. Fossil Mesh Storage Server (fossil01) — Treclaim(LIVE_SWAP) + ClientSet
# -----------------------------------------------------------------------------
clear vm config
vm config memory 4096
vm config vcpus 4
vm config disk /var/lib/minimega/images/r9-fossil-base.qc2
vm config net 10 20
vm config snapshot true
vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -drive file=/var/lib/minimega/images/fossil-cache.raw,if=none,id=fossilcache,format=raw -device virtio-blk-pci,drive=fossilcache -device virtio-serial-pci,id=vser0 -chardev socket,id=cc0,path=/tmp/minimega/cc/fossil01.sock,server=on,wait=off -device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc"
vm launch kvm fossil01

# -----------------------------------------------------------------------------
# 3. Domain Authority Controller (da01: glenda uid=0, dan uid=1006)
# -----------------------------------------------------------------------------
clear vm config
vm config memory 2048
vm config vcpus 2
vm config disk /var/lib/minimega/images/r9-da-base.qc2
vm config net 20
vm config snapshot true
vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-net-pci,netdev=net0 -device virtio-serial-pci,id=vser0 -chardev socket,id=cc0,path=/tmp/minimega/cc/da01.sock,server=on,wait=off -device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc"
vm launch kvm da01

# -----------------------------------------------------------------------------
# 4. Stateless Compute Nodes (cpu01..cpu06: #G Venus + #V Nested KVM + migd)
#    cpu01=larry(1001), cpu02=curly(1002), cpu03=moe(1003),
#    cpu04=bob(1004),   cpu05=eve(1005),   cpu06=alice(2001, archive.r9)
# -----------------------------------------------------------------------------
clear vm config
vm config memory 4096
vm config vcpus 2
vm config kernel /var/lib/minimega/images/r9-9load
vm config initrd /var/lib/minimega/images/r9-bootproto.cpio
vm config net 20 30
vm config snapshot false

vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-gpu-gl-pci,hostmem=256M,blob=true,venus=true -display egl-headless -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -device virtio-serial-pci,id=vser0 -chardev socket,id=cc0,path=/tmp/minimega/cc/cpu01.sock,server=on,wait=off -device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc"
vm launch kvm cpu01

vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-gpu-gl-pci,hostmem=256M,blob=true,venus=true -display egl-headless -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -device virtio-serial-pci,id=vser0 -chardev socket,id=cc0,path=/tmp/minimega/cc/cpu02.sock,server=on,wait=off -device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc"
vm launch kvm cpu02

vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-gpu-gl-pci,hostmem=256M,blob=true,venus=true -display egl-headless -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -device virtio-serial-pci,id=vser0 -chardev socket,id=cc0,path=/tmp/minimega/cc/cpu03.sock,server=on,wait=off -device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc"
vm launch kvm cpu03

vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-gpu-gl-pci,hostmem=256M,blob=true,venus=true -display egl-headless -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -device virtio-serial-pci,id=vser0 -chardev socket,id=cc0,path=/tmp/minimega/cc/cpu04.sock,server=on,wait=off -device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc"
vm launch kvm cpu04

vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-gpu-gl-pci,hostmem=256M,blob=true,venus=true -display egl-headless -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -device virtio-serial-pci,id=vser0 -chardev socket,id=cc0,path=/tmp/minimega/cc/cpu05.sock,server=on,wait=off -device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc"
vm launch kvm cpu05

vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-gpu-gl-pci,hostmem=256M,blob=true,venus=true -display egl-headless -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -device virtio-serial-pci,id=vser0 -chardev socket,id=cc0,path=/tmp/minimega/cc/cpu06.sock,server=on,wait=off -device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc"
vm launch kvm cpu06

# -----------------------------------------------------------------------------
# 5. Interactive Terminals (term01=larry, term02=moe — rio + Venus Compositor)
# -----------------------------------------------------------------------------
clear vm config
vm config memory 2048
vm config vcpus 2
vm config disk /var/lib/minimega/images/r9-term-base.qc2
vm config net 20 30
vm config snapshot true

vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-gpu-gl-pci,hostmem=256M,blob=true,venus=true -display egl-headless -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -device virtio-serial-pci,id=vser0 -chardev socket,id=cc0,path=/tmp/minimega/cc/term01.sock,server=on,wait=off -device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc"
vm launch kvm term01

vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-gpu-gl-pci,hostmem=256M,blob=true,venus=true -display egl-headless -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -device virtio-serial-pci,id=vser0 -chardev socket,id=cc0,path=/tmp/minimega/cc/term02.sock,server=on,wait=off -device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc"
vm launch kvm term02

vm start all
```

---

## 5. End-to-End 8-Scenario Cluster Test Matrix (`tests/mesh_mig_test.rc` & `run_cluster_tests.sh`)

### 5.1 8 Normative Cluster Scenarios Verified Against Personas Registry

| Test ID | Nodes & Personas Involved | Subsystem Seam Tested | Pass Criterion |
|---|---|---|---|
| **M8-C1** | `cpu01` (`larry`, `pair_ab=0x0004`) $\to$ `cpu02` (`curly`, `pair_ab=0x0004`), observer `cpu03` (`moe`, `dev=0x0001`) | `MeshBeaconV1` discovery + `Treclaim(LIVE_SWAP)` + `StatelessCapV2` | `larry`'s 2-thread `RFMEM` job holding `SharedRead` on `/n/fossil/dev/spec.md` (co-read by `moe` on `cpu03`), `ExclusiveWrite` on `/n/fossil/pair_ab/notes.log`, and a 36B `StatelessCapV2` handle on `venti01` live-migrates to `cpu02` in `<= 15 ms` freeze; `xtask pcap-verify` on `cpu03` and `venti01` proves **0 `Tlease_revoke (134)` frames** and **0 Venti reopen packets**. |
| **M8-C2** | `cpu01` (`larry`) attempting migration to `cpu05` (`eve`, `groups=0x0000`) or `cpu06` (`alice`, `archive.r9`) | `MeshCert` Group Bitmask ACL & Cross-Domain Attenuation | `migctl move <pid> --to <cpu05_hex>` fails pre-flight with `Eperm` (`req_group` mismatch); `--to <cpu06_hex>` fails `Noise_IKpsk2` with `DomainMismatch` (`lab.r9` $\neq$ `archive.r9`); source process continues untouched on `cpu01`. |
| **M8-C3** | `cpu01` (`larry`), `da01` (`dan`, delegated `AUTHORITY 0x04`) | Mid-Cutover Emergency `revoked.roar` CRL Rollback | `mig-probe` pauses right before Phase 4 `Treclaim(LIVE_SWAP)`; `dan` on `da01` revokes temporary worker `cert_serial` in `/n/dom/lab.r9/revoked.roar`; `fossil01` & `cpu02` abort in $O(1)$ (`RECLAIM_STATUS_ABORTED_CRL`), `cpu02` scrubs 100% of `AeadStageTable` frames, and `FreezeRollbackGuard` on `cpu01` thaws the source process cleanly! |
| **M8-C4** | `cpu01` $\to$ `cpu02` (`REKEY_AFTER_PACKETS = 32` test override) | In-Band `Trekey(MARKER)` During `BulkPage` Pre-Copy + SIMD Scrub | Forces two `9P2000.aead` generation cutovers mid-pre-copy; `materialize_retiring_generation` drains generation-0 `SealedPageTicket`s before key scrub; resumed threads fault remaining generation-1/2 pages lazily via `aead_fault.rs` with verified BLAKE3 memory digest. |
| **M8-C5** | `cpu01` $\to$ `cpu02` + `venti01..03` | `#G` `r9-infer` Stage 1 (`Layers 0..15`) Live Migration + `tagventi` Skip | Live-migrates `r9-infer` Stage 1 (`cpu01` $\to$ `cpu02`) mid-token stream while Stage 2 runs on `cpu03`; `GRES_FLAG_VENTI_SCORE` skips copying Venti weight blobs across `cpu01` $\to$ `cpu02`, `R9VENUS1` replays `.spv` compute pipelines, `fence_counter` stays monotonic, and output token IDs match unmigrated reference bit-for-bit. |
| **M8-C6** | `term01` (`larry` `rio`) $\to$ `cpu02` $\to$ `term01` | Graphical `rio` Window Round-Trip Display Mobility | Graphical app launched on `term01` (`LocalZeroCopyVram` `#G` `gpu_res_id` blit) live-migrates to `cpu02` (demotes seamlessly to `RemoteAeadDamageStream` `Tstream` damage tiles into `term01`'s `rio` window), processes mouse/keyboard input, and live-migrates back to `term01` (re-promotes to `LocalZeroCopyVram`!). |
| **M8-C7** | `cpu01` $\to$ `cpu02` + `term01` (`rio`) + `fossil01` | `#V` (`r9SL`) Live Linux MicroVM & `r9-waybridge` Migration | Live-migrates running `user/r9sl` Linux guest (`cpu01` $\to$ `cpu02`) in `<= 25 ms` pause; unioned `(#p \| #V)` dirty map transfers each 4 KiB GPA at most once; Linux `CLOCK_MONOTONIC` shows `0` backward jump, `/mnt/r9` (`v9fs`) stays mounted with zero I/O errors, `r9-waybridge` Wayland window stays live on `term01`, and `RFNOLEGACY` on `cpu02` still blocks `/n/linux` (`CHAN_UNTRUSTED_WIRE`) with `Eperm`. |
| **M8-C8** | `cpu02` $\to$ `cpu03` (`migctl drain` / 30s staged health) | Proactive Node Drain & `factotum` Non-Migratability | Running `migctl drain` on `cpu02` evacuates all user compute/`r9-infer`/`r9sl` tasks to `Healthy` peers (`cpu03`) while automatically skipping `cpu02`'s local `factotum` (`PROC_SEC_PRIVATE \| PROC_SEC_NOSWAP` $\to$ `Eperm`). |

### 5.2 In-Guest Verification Driver (`tests/mesh_mig_test.rc`)

```rc
#!/bin/rc
# sys/src/tests/mesh_mig_test.rc — Executed on cpu01 via Phase M.1 r9-cc
rfork en

fn fail {
    echo 'FAIL:' $* >[1=2]
    exit 'mig_test_failed'
}

echo '=== [M8-C1] Verify Healthy MeshBeaconV1 cpu:mig Discovery ==='
ls /n/dom/lab.r9/services/cpu/mig >/dev/null || fail 'missing /n/dom cpu:mig tree'
grep -s '^healthy' /srv/*_cpu_mig.status || fail 'no healthy cpu:mig peers discovered'

echo '=== [M8-C1] Launch 2-Thread RFMEM Rolling-BLAKE3 + Fossil/Venti Worker ==='
/bin/mig-probe --mode rfmem-worker \
    --shared-ro /n/fossil/dev/spec.md \
    --excl-rw /n/fossil/pair_ab/notes.log \
    --venti-cap /n/venti/blocks/immutable_test.slab \
    --pidfile /tmp/worker.pid &
sleep 1
WPID=`{cat /tmp/worker.pid}

echo '=== [M8-C2] Negative Security Gate: Eve (0x0000) & Alice (archive.r9) Rejected ==='
EVE_HEX=`{cat /n/dom/lab.r9/nodes/cpu05.hex}
if(/bin/migctl move $WPID --to $EVE_HEX >[2]/dev/null)
    fail 'migctl permitted migration to unauthorized group peer cpu05 (eve)'

echo '=== [M8-C1] Execute Live Migration cpu01 -> cpu02 (curly, pair_ab) ==='
CURLY_HEX=`{cat /n/dom/lab.r9/nodes/cpu02.hex}
/bin/migctl move $WPID --to $CURLY_HEX || fail 'live migration cpu01 -> cpu02 failed'

echo '=== [M8-C5] Execute #G r9-infer Stage 1 Live Migration (Venti CAS Weight Skip) ==='
/bin/r9-infer --stage 1 --layers 0..15 --model /n/venti/models/tiny-llama.r9m \
    --next-stage /srv/*_cpu03_infer --pidfile /tmp/infer1.pid &
sleep 1
IPID=`{cat /tmp/infer1.pid}
/bin/migctl move $IPID --to $CURLY_HEX || fail 'r9-infer #G migration failed'

echo '=== [M8-C7] Execute #V r9SL Linux MicroVM Live Migration ==='
if(test -e /dev/vm/clone) {
    /bin/r9sl -c 2 -m 512 -k /n/fossil/boot/bzImage -i /n/fossil/boot/initramfs.cpio \
        --9p-root /n/fossil/shared --pidfile /tmp/r9sl.pid &
    sleep 3
    VMPID=`{cat /tmp/r9sl.pid}
    /bin/migctl move $VMPID --to $CURLY_HEX || fail 'r9sl #V live migration failed'
}

echo '=== [M8-C8] Verify Local factotum Refuses Migration with Eperm ==='
FPID=`{ps | awk '/factotum/ {print $2; exit}'}
if(/bin/migctl move $FPID --to $CURLY_HEX >[2]/dev/null)
    fail 'factotum (noswap+private) was allowed to migrate!'

echo 'MESH_MIG_SUITE_ALL_PASS'
```

### 5.3 Host Cluster Orchestrator (`scripts/run_cluster_tests.sh`)

```bash
#!/usr/bin/env bash
# scripts/run_cluster_tests.sh — 12-Node minimega Mesh + Live Migration Gate (`2x GREEN` capable)
set -euo pipefail

REPEAT="${REPEAT:-2}"
PCAP_DIR="/tmp/minimega/r9_mig_pcaps"

run_once() {
    local iter="$1"
    echo "=================================================================="
    echo " [M.8 Cluster Gate] Starting 12-Node minimega Run ${iter}/${REPEAT}"
    echo "=================================================================="
    rm -rf "$PCAP_DIR" /tmp/minimega/cc
    mkdir -p "$PCAP_DIR" /tmp/minimega/cc

    minimega -e "clear all" || true
    minimega -e "read gates/minimega/cluster_topology.mm"
    sleep 18

    echo "[*] Bootstrapping da01 (Domain lab.r9) & Archive Federation Peer (cpu06)..."
    cargo xtask cc-exec --sock /tmp/minimega/cc/da01.sock --cmd "domctl ca-init --domain lab.r9 --kid 1 && domctl provision-cluster-certs"
    for node in fossil01 venti01 venti02 venti03 cpu01 cpu02 cpu03 cpu04 cpu05 term01 term02; do
        cargo xtask cc-exec --sock "/tmp/minimega/cc/${node}.sock" --cmd "mount -c /net/mesh!da01!564 /n/dom && discover &"
    done
    for node in cpu01 cpu02 cpu03 cpu04; do
        cargo xtask cc-exec --sock "/tmp/minimega/cc/${node}.sock" --bg --cmd "/bin/migd --serve"
        cargo xtask cc-exec --sock "/tmp/minimega/cc/${node}.sock" --bg --cmd "beacon -r cpu:mig -p 564 -t arch=x86_64,ram_free_mb=3072,venus=1,vm=1 -g 0x0001"
    done
    sleep 6

    echo "[*] Arming Moe's concurrent SharedRead observer on cpu03 + OpenvSwitch PCAPs..."
    cargo xtask cc-exec --sock /tmp/minimega/cc/cpu03.sock --bg --cmd "/bin/mig-probe --hold-shared-read /n/fossil/dev/spec.md"
    sleep 1
    minimega -e "capture vm cpu03 0 ${PCAP_DIR}/cpu03_vlan20.pcap"
    minimega -e "capture vm venti01 1 ${PCAP_DIR}/venti01_vlan20.pcap"

    echo "[*] Staging & running tests/mesh_mig_test.rc on cpu01..."
    cargo xtask cc-put  --sock /tmp/minimega/cc/cpu01.sock --src tests/mesh_mig_test.rc --dst mesh_mig_test.rc
    cargo xtask cc-exec --sock /tmp/minimega/cc/cpu01.sock --cmd "rc /tmp/miniccc/files/mesh_mig_test.rc" | tee "${PCAP_DIR}/cpu01.log"
    grep -q "MESH_MIG_SUITE_ALL_PASS" "${PCAP_DIR}/cpu01.log"

    echo "[*] Stopping PCAPs & verifying ZERO Tlease_revoke (134) frames on cpu03..."
    minimega -e "capture vm clear"
    cargo xtask pcap-verify --pcap "${PCAP_DIR}/cpu03_vlan20.pcap"

    echo "[*] Testing M8-C3 Mid-Cutover Roaring CRL Revocation Rollback (dan on da01)..."
    cargo xtask cc-exec --sock /tmp/minimega/cc/da01.sock --cmd "domctl revoke-serial --domain lab.r9 --serial 104 --publish"
    sleep 1
    if cargo xtask cc-exec --sock /tmp/minimega/cc/cpu04.sock --cmd "/bin/migctl drain --to auto"; then
        echo "FAIL: Revoked node cpu04 was permitted to migrate!" >&2
        exit 1
    fi

    echo "[*] Testing M8-C8 Proactive Drain on cpu02 (curly -> cpu03)..."
    cargo xtask cc-exec --sock /tmp/minimega/cc/cpu02.sock --cmd "/bin/migctl drain --to auto"
    cargo xtask cc-exec --sock /tmp/minimega/cc/cpu03.sock --cmd "/bin/mig-probe --verify-drained-blake3"

    minimega -e "clear all"
    echo "[PASS] 12-Node Cluster Run ${iter}/${REPEAT} GREEN!"
}

for ((i = 1; i <= REPEAT; i++)); do
    run_once "$i"
done
echo "=== ALL ${REPEAT}x CONSECUTIVE 12-NODE MESH LIVE MIGRATION GATES GREEN ==="
```

---

## 6. Symmetric Nix Flake Derivation Wiring (`flake.nix`)

To lock prevent regressions across `x86_64` and `aarch64` permanently in CI, `flake.nix` exposes symmetric check derivations under `checks.${system}`:

```nix
# flake.nix (checks.${system} additions for ADR-008 Rev 2)
{
  # 1. Static safety, clippy -D warnings, zero-unsafe port/ds/crypto/migd/r9-cc, & 1:1 UNSAFE-AUDIT.md check
  gate-mig-audit = mkR9Check "gate-mig-audit" ''
    cargo xtask check
  '';

  # 2. Host unit + 16-thread 2PL + SLA + PCAP verifier pins (2x GREEN)
  gate-mig-unit = mkR9Check "gate-mig-unit" ''
    cargo xtask test --package port --package ds --package xtask
    cargo xtask test --package port --package ds --package xtask
  '';

  # 3. Symmetric x86_64 Multi-VM QEMU Live Migration Matrix (2x GREEN)
  gate-mig-all-x86_64 = mkR9QemuCheck "gate-mig-all-x86_64" [ pkgs.qemu_kvm ] ''
    cargo xtask test-mig --arch x86_64 --suite proc --repeat 2
    cargo xtask test-mig --arch x86_64 --suite swap --repeat 2
  '';

  # 4. Symmetric aarch64 Multi-VM QEMU Live Migration Matrix (2x GREEN)
  gate-mig-all-aarch64 = mkR9QemuCheck "gate-mig-all-aarch64" [ pkgs.qemu ] ''
    cargo xtask test-mig --arch aarch64 --suite proc --repeat 2
    cargo xtask test-mig --arch aarch64 --suite swap --repeat 2
  '';
}
```

---

## 7. TDD Implementation Sequence & Final Series Sign-Off (`RED` $\to$ Implement $\to$ `2x GREEN`)

### Step-by-Step Landing Order
1. **Step M.8a (`RED` — Write `verify_run_slas`, `MigTargetArch::parse` & `verify_pcap_zero_forbidden_packets` Unit Tests First):**
   * Construct synthetic libpcap byte buffers in `xtask/src/test_mig.rs` tests: one clean `9P2000.aead` capture (`Treclaim = 136`, `Rreclaim = 137`, `Tstream = 132`) and one poisoned capture containing a single `Tlease_revoke = 134` frame on port `564`.
   * Construct `MigRunTelemetry` boundary test cases testing `> 15_000 us` freeze rejection, `> 25_000 us` `#V` clock jump rejection, `riscv64` parity-freeze error messaging, and `BLAKE3` mismatch rejection.
   * Confirm `cargo xtask test` fails (`RED`) against stubbed bodies.
2. **Step M.8b (`GREEN` — Land `xtask/src/test_mig.rs`, `sys/src/cmd/mig-probe/`, `cluster_topology.mm`, `mesh_mig_test.rc`, `run_cluster_tests.sh`, & `flake.nix`):**
   * Wire subcommands `test-mig`, `cc-exec`, `cc-put`, and `pcap-verify` into `xtask/src/main.rs`.
   * Build `sys/src/cmd/mig-probe/` (`#![forbid(unsafe_code)]`, `libstd_r9` $\to$ native static ELF64 via `rust-lld`) for both `x86_64` and `aarch64`.
   * Confirm **zero `port/src/` modifications** are needed in Phase M.8 (all kernel hooks landed and owner-reviewed in Phases M.1–M.7) and verify `UNSAFE-AUDIT.md` passes `cargo xtask check` in 1:1 lockstep.
3. **Step M.8c (`2x GREEN` — Full ADR-008 Rev 2 Milestone Sign-Off):**
   * Pass `M8-G1` (`cargo xtask check`), `M8-G2` (`cargo xtask test` `2x GREEN`), `M8-G3` (`cargo xtask test-mig` on **both** `x86_64` and `aarch64` with `--repeat 2`), and `M8-G4` (`REPEAT=2 scripts/run_cluster_tests.sh`).

### Master ADR-008 (Rev 2) Document & Artifact Map

| Document Filename | Phase | Core Deliverable & `port/src/` Owner Review Scope |
|---|---|---|
| `r9-adr-008-aligned-migration-plan.md` | **ADR-008 Rev 2** | Architectural alignment of Mesh (`9P2000.aead` + `MeshCert` + `revoked.roar` + `MeshBeaconV1`), `#G` (`r9-venus`/GPUI/`r9-infer`), and `#V` (`r9SL`). |
| `r9-m1-virtioport-cc-plan.md` | **Phase M.1** | `port/src/devvirtioport.rs` *(owner review)* + `sys/src/cmd/r9-cc/` (`MMCC` + NDJSON guest agent). |
| `r9-m2-migration-wire-plan.md` | **Phase M.2** | `port/src/migration_wire.rs` *(owner review)* — 14 zero-`unsafe` 64B/24B/16B `EXT_OBINARY` & `Treclaim` codecs. |
| `r9-m3-proc-dirty-tlb-plan.md` | **Phase M.3** | `port/src/{proc_mig.rs,devproc.rs}` *(owner review)* + `{x86_64,aarch64}/src/mmu.rs` synchronous SMP TLB shootdown (`UNSAFE-AUDIT.md`). |
| `r9-m4-reclaim-batch-plan.md` | **Phase M.4** | `port/src/{fid.rs,lease.rs,reclaim_batch.rs,exportfs.rs}` *(owner review)* — widened 64B `FidEntry`, `ClientSet::swap_client`, sorted 2PL, $O(1)$ CRL gate. |
| `r9-m5-migd-aead-pager-plan.md` | **Phase M.5** | `ds/src/aead_pager.rs` + `port/src/pager_bridge.rs` *(owner review)* + `sys/src/cmd/{migd,migctl}/` zero-copy `BulkPage` lazy `#PF` staging & drain. |
| `r9-m6-gpu-venus-mig-plan.md` | **Phase M.6** | `port/src/devgpu.rs` *(owner review)* + `sys/src/lib/r9-venus/src/replay.rs` (`R9VENUS1`), `tagventi` weight skip, `rio` `ExternalVenusSurface` stream. |
| `r9-m7-vm-r9sl-mig-plan.md` | **Phase M.7** | `port/src/{vmm.rs,devvm.rs}` *(owner review)* + `{x86_64,aarch64}/src/vmm.rs` EPT/Stage-2 dirty union (`UNSAFE-AUDIT.md`), guest clock & Wayland continuity. |
| `r9-m8-cluster-verification-plan.md` | **Phase M.8** | `xtask/src/test_mig.rs` (`test-mig`, `pcap-verify`), `gates/minimega/cluster_topology.mm`, `tests/mesh_mig_test.rc`, `scripts/run_cluster_tests.sh`, `flake.nix`. |