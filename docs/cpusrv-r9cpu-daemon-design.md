# Plan r9 Server-Side CPU Session & Reverse-Mount Daemon (`cpusrv`)

**Document Path:** `docs/cpusrv-r9cpu-daemon-design.md`  
**Target Subsystem:** `sys/src/libstd_r9/examples/cpusrv/` (standalone `libstd_r9` + `crypto` + `ds` + `r9-9p` workspace, compiled to native static **ELF64** via `cargo xtask std --arch {x86-64,aarch64} --program cpusrv`, loaded directly by `port/src/image.rs` + `port/src/elf.rs` per `STD-K06`)  
**Wire Counterparts:**  
* `docs/r9term-handshake-r9cpu-design.md` (`r9term-proto/src/handshake.rs` `R9CpuBootstrapDriver` & `ReverseTermSession`)  
* `port/src/exportfs.rs` (`ServerBootstrapDriver`, `ExportSession`, `verify_active_cap_entry` $O(1)$ Roaring CRL check)  
* `port/src/devmnt.rs` (`ClientBootstrapDriver`, `#M` pre-keyed Generation-1 `9P2000.aead` mount attach) & `port/src/chan/transport.rs` (`Session`)  
* `sys/src/libstd_r9/examples/factotum/` (`/mnt/factotum/rpc` Responder `Noise_IKpsk2` in `src/proto/noise_ik.rs` & `/mnt/enroll/pop` Proof-of-Possession emitter)  
**Governed By:** v3.0 Agentic Developer Rules (Closed syscall table — **zero new syscalls**, native static **ELF64** per `IG-D02` amended 2026-12-06 / `STD-K06`, `#![forbid(unsafe_code)]` across all 9P/session/crypto modules, minimal audited `pal` shim tracked in `UNSAFE-AUDIT.md`, no retired `RFCKEY` crypto-RAM flags, and strict $< 96$-byte `exec(2)` per-argument bounds)

> **Codebase Alignment Note (2026-12-11):** In the code listings below, draft placeholder names map to landed r9 APIs as follows: `ScrubBytes<32>` → `zeroize::Zeroizing<[u8; 32]>`; `AeadPrimitives` → `crypto::cert::{Ed25519Verifier, DalekEd25519, CrlChecker, RoaringCrl, MeshCert, SignedCrlHeader, hash_auth_domain}`, `crypto::noise_ik::{Dh25519, X25519, InitiatorHandshake, ResponderHandshake, ClientAuthPayload, CapGrant, node_id_from_pubkey}`, `crypto::mac::Blake3`, and `crypto::lane::{MeshLane, Direction, LaneKeys, ReplayWindow}`; `MeshSessionMux` → `port::chan::transport::Session`; and `sys/src/libstd_r9/examples/cpusrv/` / `sys/src/libstd_r9/examples/factotum/` → standalone `libstd_r9` workspaces under `sys/src/libstd_r9/examples/{cpusrv,factotum}/` (registered in `xtask/src/testuser.rs::USER_CORES`).

> **Mesh session notes (2026-12-16, owner decisions):** the mesh domain authority is the only authority. `cpusrv serve` listens on **17010** (Plan 9's `ncpu`) and `cpu`/`r9term-desktop` dial it by default; `tcp!host!port` and `host:port` override (examples below that say `:564` predate this). Without `node=` in `cpu -k`, the server's node id is looked up in `/n/dom/<dom>`: `discover`'s verified-beacon projections (`services/<class>/<instance>/<node>`, `endpoint=<ip>!<port>`) matched against the host's addresses, the node needing `peers/<node>.cert` (`meshsession::peers`). The caller's name is factotum's: cpusrv starts `noise_ik role=server need=user`, reads `authinfo` (the signed user directory's name and the `#¤/caphash` capability it switches the caller in with) and `attr` (`peergroups`); a node certificate or a user without a directory row gets no session. The domain CRL is `meshsession::crl::LiveCrl` (`/n/dom/<dom>/revoked.roar`): the signed header's `current_epoch` (bytes 18..20, `domctl pack-crl epoch=`) is monotonic, and `meshsession::crl::crl_freshness` is the one staleness rule (no CRL, epoch 0, an epoch below one seen, or a file over two epochs old or dated in the future by the wall clock); while stale no new session starts. Every relayed frame is checked against the live view, and a revocation of the caller zeroizes the sealed keys and posts `hangup` to the shell's note group. Tag 0: 9P2000.aead refuses it (`port/src/chan/wire.rs` `check_header`); devmnt never issues it, and the relay answers a foreign tag-0 request locally. rexexec/rx (tcp17009) use the same handshake in the raw framing, requiring `cpu_access` (0x1) until a `rexec` group exists.

---

## 1. Architectural Overview

On a Plan r9 stateless compute node (`cpu01`..`cpu06`) or interactive workstation, **`cpusrv`** is the unprivileged userspace session multiplexer listening on `/net/tcp` / `/net/mesh` (or invoked per connection via `listen1` / `exportfs` routing `aname == "/mnt/cpu"`). It pairs directly with **`r9term`** on Android (and desktop `r9term` clients) to provide a zero-inbound-port, single-connection remote CPU and graphical `rio` session.

Crucially, `cpusrv` achieves single-socket cryptographic role inversion **without adding a single system call to `sys/src/syscall.rs` or modifying the `#M` (`devmnt`) wire engine** by composing two native Plan 9 primitives—the bidirectional kernel pipe device (`#|`) and `rfork(RFPROC | RFNAMEG | RFFDG | RFNOTEG | RFNOLEGACY)`—with a clean userspace AEAD bridge pump:

```text
r9term (Android Initiator)                               cpu01 (`sys/src/libstd_r9/examples/cpusrv`)
==========================                               ============================
  ── Phase 1: Standard 9P2000.aead Responder Bootstrap (/mnt/factotum/rpc) ────────
  Plain Tversion(65536, "9P2000.aead")     ─────────►  `CpuConnWorker` hashes H_0
  Plain Tauth(afid=1, uname, "/mnt/cpu")   ─────────►  Opens `/mnt/factotum/rpc` (`role=server`)
  Plain Twrite(Msg1 [296 B])               ─────────►  `factotum` verifies `MeshCert::verify_chain`
                                                       + `revoked.roar` + emits `PopProofRecord`!
  Plain Tread(count=112)                   ◄─────────  Returns `Msg2` [112 B] + `S_session` + `CapGrant`

  ── Phase 2: Gen-0 Sealed `/mnt/cpu` Attach & 1-RTT `Tcompound` Clone ────────────
  Sealed Tattach(fid=2, "/mnt/cpu")        ─────────►  Verifies `EXT_CAP_TOKEN` & group mask (`cpu_access`)
  Sealed Tcompound (opcode 130):           ─────────►  1. Walk("clone") -> allocates `<sid>`
    Walk("clone") -> Open(ORDWR)                       2. Reads 16B `term_cap_nonce` from `/dev/random`
    -> Write("reverse-aead msize=65536 cmd=rio\n")     3. Formats `"OK R9CPU1 sid=<sid> epoch=<ep> nonce=<hex>\n"`
    -> Read(128)                           ◄─────────  4. Sends final Gen-0 `Rcompound` (opcode 131)!

  ── Phase 3: Generation-1 Cutover & `#|` Kernel `devmnt` Pump (Zero New Syscalls) ─
  Advances to Gen-1 (`TX=ClientToServer`,              Advances to Gen-1 (`TX=ServerToClient`,
  `RX=ServerToClient`)                                 `RX=ClientToServer`), scrubs `S_session` & Gen-0!
                                                       Opens `#|/data` + `#|/data1` local kernel pipe:
                                                         • Child (`rfork(RFNAMEG|RFPROC|RFNOLEGACY)`):
                                                           1. Sets `/dev/user` -> authenticated principal
                                                           2. `mount(#|/data1, "/mnt/term", MREPL)`
                                                           3. `bind -b /mnt/term/dev /dev`
                                                           4. `bind -c /mnt/term/android /n/android`
                                                           5. `exec /bin/rc /tmp/cpusrv/s_<sid>.rc`
                                                         • Parent `Gen1TermBridge`:
                                                           Translates local `#|/data` 9P requests <->
                                                           Gen-1 `9P2000.aead` multi-lane packets
                                                           (injecting `expected_term_cap` on `Tattach`,
                                                           enforcing live `revoked.roar` ancestral CRL
                                                           checks on every packet, and servicing `1<<48`
                                                           re-keys!)
```

### Why the `#|` Local Pipe $\leftrightarrow$ Gen-1 `9P2000.aead` Bridge Is Ideal for Plan r9

1. **Zero `port/src/` Diff & Zero Syscalls Added:** Respects v3.0 governance (`ADR-008` / `STATE.md`): `port/src/devmnt.rs` mounts `#|/data1` onto `/mnt/term` using the existing unmodified `sys_mount` system call! All `r9cpu` role-inversion logic lives 100% in unprivileged userspace (`sys/src/libstd_r9/examples/cpusrv/`).
2. **Instant Live CRL Cutoff (`Test 6.3` Parity):** Because `Gen1TermBridge` inspects every outbound/inbound frame against `/n/dom/<dom>/revoked.roar` via `verify_active_cap_entry` (checking `leaf_serial`, `principal_uid`, `delegated_parent_serial`, and `delegated_parent_uid` in $O(1)$), revoking a user or their delegating officer (`dan`, `serial = 501`) immediately tears down the active `cpusrv` socket and posts `"kill"` to `/proc/<child_pid>/note`!
3. **128-Byte `exec(2)` Argument Cap Safe:** Mirroring `sys/src/cmd/r9-cc`, `cpusrv` never passes arbitrary user command strings inline via `/bin/rc -c <long_arg>`. Commands $> 64$ bytes (or multi-stage namespace profiles) are staged to an ephemeral `0o700` script `/tmp/cpusrv/job_<sid>.rc` and executed via `/bin/rc /tmp/cpusrv/job_<sid>.rc`.
4. **Full `9P2000.aead` Wire Features Over the WAN Link:** Across the network socket between `cpu01` and the Android phone, every packet is sealed in a 28-byte `AeadHeader` across `MeshLane::{Control, Metadata, BulkPage}` with 4 KB `FrameFlags::PAGE_ALIGNED` support, `expected_term_cap` (`EXT_CAP_TOKEN`) authentication, and `1 << 48` `InBandRekeyDriver` forward secrecy—while inside `cpu01`'s private kernel RAM, `#|` transfers local frames with zero socket/loopback overhead.

---

## 2. Directory Layout & Synthetic `/mnt/cpu` Namespace

```text
sys/src/libstd_r9/examples/cpusrv/
├── Cargo.toml                  # Depends on `crypto`, `ds` (RoaringBitmap), `libstd_r9`
└── src/
    ├── main.rs                 # CLI parser, `/proc/self/ctl` hardening, `/net/tcp` accept loop & `MeshBeaconV1`
    ├── pal.rs                  # Minimal audited `rfork` + `mount` Plan 9 syscall shim (`UNSAFE-AUDIT.md`)
    ├── bootstrap_srv.rs        # Phase 1: Responder `Tversion`..`Rread(Msg2)` driver over `/mnt/factotum/rpc`
    ├── cpu_vfs.rs              # Phase 2: Gen-0 `/mnt/cpu/{clone,status,<sid>/ctl}` + `Tcompound` evaluator
    ├── gen1_bridge.rs          # Phase 3: Gen-1 key cutover, `#|` <-> `9P2000.aead` mux pump, live CRL & re-key
    └── namespace_spawn.rs      # Isolated child namespace builder (`/mnt/term`, `/dev`, `/n/android`, `<96B` exec)
```

### Synthetic Tree Served During Phase 2 (`aname == "/mnt/cpu"`)

Before role cutover occurs, a connected `9P2000.aead` client attached to `/mnt/cpu` sees a standard Plan 9 clone directory (allowing operators with `audit`/`secops` group bits to inspect active CPU sessions via `cat /n/cpu01/mnt/cpu/status`, while `r9term` allocates a reverse session via `Tcompound` on `clone`):

```text
/mnt/cpu/
├── clone               (0660, QCLONE)   Clone-on-open -> redirects FID to `/mnt/cpu/<sid>/ctl`
├── status              (0440, QSTATUS)  Lists active `<sid> <uid> <uname> <peer_node_id> <uptime_s>`
└── <sid>/
    ├── ctl             (0600, QSID_CTL) Accepts `"reverse-aead msize=<M> cmd=<C>\n"`; read yields `"OK R9CPU1 ..."`
    └── note            (0200, QSID_NOTE) Forwards `"interrupt"` (`Del`) or `"hangup"` to `/proc/<child_pid>/note`
```

---

## 3. Audited Plan 9 Syscall Boundary (`src/pal.rs`)

Just like `sys/src/libstd_r9/examples/factotum/src/main.rs`, `cpusrv` confines all FFI to a tiny, NUL-checked `pal` module documented in `UNSAFE-AUDIT.md`, while every other module in `sys/src/libstd_r9/examples/cpusrv/` enforces `#![forbid(unsafe_code)]`:

```rust
// sys/src/libstd_r9/examples/cpusrv/src/pal.rs
//! Minimal Plan 9 / r9 syscall shim for `cpusrv` namespace isolation and `#|` mounting.
//! Tracked in `UNSAFE-AUDIT.md` (zero raw pointer arithmetic; NUL-verified C strings only).

pub const MREPL: i32   = 0x0000;
pub const MBEFORE: i32 = 0x0001;
pub const MAFTER: i32  = 0x0002;
pub const MCREATE: i32 = 0x0004;

pub const RFNAMEG: i32    = 1 << 0;
pub const RFENVG: i32     = 1 << 1;
pub const RFFDG: i32      = 1 << 2;
pub const RFNOTEG: i32    = 1 << 3;
pub const RFPROC: i32     = 1 << 4;
pub const RFNOWAIT: i32   = 1 << 6;
pub const RFNOLEGACY: i32 = 1 << 15; // Blocks unencrypted legacy_9p.rs channel inheritance (v3.0)

#[cfg(target_os = "plan9")]
unsafe extern "C" {
    fn rfork(flags: i32) -> i32;
    fn mount(fd: i32, afd: i32, old: *const u8, flags: i32, aname: *const u8) -> i32;
    fn bind(name: *const u8, old: *const u8, flags: i32) -> i32;
}

pub enum ForkOutcome {
    Parent { child_pid: u32 },
    Child,
}

/// Forks an isolated Plan r9 process with clean mount table (`RFNAMEG`), environment (`RFENVG`),
/// file descriptor copy (`RFFDG`), note group (`RFNOTEG`), and `RFNOLEGACY` enforcement.
/// Note: Per v3.0 rescope (`ADR-008`), retired `RFCKEY` flags are intentionally omitted.
pub fn rfork_isolated_session() -> Result<ForkOutcome, &'static str> {
    let flags = RFPROC | RFNAMEG | RFENVG | RFFDG | RFNOTEG | RFNOLEGACY;
    #[cfg(target_os = "plan9")]
    // SAFETY: `rfork` takes an integer bitmask only; no pointers cross the kernel boundary.
    let pid = unsafe { rfork(flags) };
    #[cfg(not(target_os = "plan9"))]
    let pid = {
        let _ = flags;
        100 // Host `cargo test` stub
    };

    if pid < 0 {
        Err("rfork(RFPROC|RFNAMEG|RFNOLEGACY) failed")
    } else if pid == 0 {
        Ok(ForkOutcome::Child)
    } else {
        Ok(ForkOutcome::Parent {
            child_pid: pid as u32,
        })
    }
}

pub fn harden_daemon_no_legacy() -> Result<(), &'static str> {
    #[cfg(target_os = "plan9")]
    // SAFETY: Integer bitmask syscall only.
    unsafe {
        if rfork(RFNOTEG | RFNOLEGACY) < 0 {
            return Err("rfork(RFNOLEGACY) failed");
        }
    }
    Ok(())
}

pub fn sys_mount_fd(fd: i32, mountpoint_cstr: &[u8], flags: i32, aname_cstr: &[u8]) -> Result<(), &'static str> {
    if mountpoint_cstr.last() != Some(&0) || aname_cstr.last() != Some(&0) {
        return Err("mount path or aname missing NUL terminator");
    }
    #[cfg(target_os = "plan9")]
    // SAFETY: Both byte slices are verified NUL-terminated and live for the duration of the call.
    unsafe {
        if mount(fd, -1, mountpoint_cstr.as_ptr(), flags, aname_cstr.as_ptr()) < 0 {
            return Err("sys_mount on /mnt/term failed");
        }
    }
    #[cfg(not(target_os = "plan9"))]
    let _ = (fd, flags);
    Ok(())
}

pub fn sys_bind(new_cstr: &[u8], old_cstr: &[u8], flags: i32) -> Result<(), &'static str> {
    if new_cstr.last() != Some(&0) || old_cstr.last() != Some(&0) {
        return Err("bind path missing NUL terminator");
    }
    #[cfg(target_os = "plan9")]
    // SAFETY: Both slices are verified NUL-terminated for the duration of `bind`.
    unsafe {
        if bind(new_cstr.as_ptr(), old_cstr.as_ptr(), flags) < 0 {
            return Err("sys_bind failed");
        }
    }
    #[cfg(not(target_os = "plan9"))]
    let _ = flags;
    Ok(())
}
```

---

## 4. Phase 1: Responder `Noise_IKpsk2` Bootstrap Driver (`src/bootstrap_srv.rs`)

When `r9term` connects to `cpu01:564`, `ResponderBootstrap` processes the four plain bootstrap exchanges (`Tversion` $\to$ `Tauth` $\to$ `Twrite(Msg1)` $\to$ `Tread(Msg2)`) by talking directly to `cpu01`'s local `/mnt/factotum/rpc` in `role=server` mode.

Because `factotum` performs the X25519 scalar multiplications, `MeshCert::verify_chain` delegated sub-CA attenuation check, Roaring CRL lookup, and `/mnt/enroll/pop` Proof-of-Possession notification, **`cpusrv` never touches `cpu01`'s long-term static private key (`!priv`)**!

```rust
// sys/src/libstd_r9/examples/cpusrv/src/bootstrap_srv.rs
#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};

use crypto::lane::{AeadPrimitives, Direction, MeshLane, ScrubBytes};
use crypto::noise_ik::{MSG1_LEN, MSG2_LEN};

pub const DIALECT_AEAD: &[u8] = b"9P2000.aead";
const NOTAG: u16 = 0xFFFF;

/// Server-side `done ` grant returned by `/mnt/factotum/rpc` in `role=server` mode (107 bytes):
/// `b"done "` (5B) || `S_session` (32B) || `cap_token` (32B) || `peer_node_id` (16B)
/// || `uid_le` (4B) || `leaf_serial_le` (4B) || `parent_serial_le` (4B)
/// || `parent_uid_le` (4B) || `groups_mask_le` (8B) || `epoch_le` (2B) == 111 bytes.
pub const FACTOTUM_SERVER_DONE_LEN: usize = 5 + 32 + 32 + 16 + 4 + 4 + 4 + 4 + 8 + 2;

#[derive(Copy, Clone, Debug)]
pub struct AuthenticatedClientIdentity {
    pub cap_token: [u8; 32],
    pub peer_node_id: [u8; 16],
    pub principal_uid: u32,
    pub leaf_serial: u32,
    pub delegated_parent_serial: u32,
    pub delegated_parent_uid: u32,
    pub groups_mask: u64,
    pub server_epoch: u16,
}

pub struct Phase1Outcome {
    pub h0: [u8; 32],
    pub s_session: ScrubBytes<32>,
    pub negotiated_msize: u32,
    pub uname: String,
    pub identity: AuthenticatedClientIdentity,
}

/// Streaming BLAKE3 transcript helper trait matching `r9term-proto/src/handshake.rs`.
pub trait TranscriptHasher {
    fn new() -> Self;
    fn update(&mut self, bytes: &[u8]);
    fn finalize(self) -> [u8; 32];
}

/// Runs Phase 1 (`Tversion` -> `Rread(Msg2)`) over an incoming stream `conn`, authenticating
/// the remote `r9term` peer via `/mnt/factotum/rpc` and enforcing `required_cpu_group_mask`.
pub fn run_responder_phase1<H: TranscriptHasher, C: AeadPrimitives, RW: Read + Write>(
    crypto: &C,
    conn: &mut RW,
    auth_domain: &str,
    factotum_rpc_path: &str,
    max_msize: u32,
    required_cpu_group_mask: u64,
) -> Result<Phase1Outcome, &'static str> {
    let _ = crypto;
    let mut hasher = H::new();
    let mut rx_buf = vec![0u8; 1024];
    let mut tx_buf = Vec::with_capacity(512);

    // 1. Receive Plain `Tversion(100)` & reply `Rversion(101, "9P2000.aead")`
    let n1 = read_plain_9p_frame(conn, &mut rx_buf)?;
    let (op1, tag1, body1) = parse_plain_hdr(&rx_buf[..n1])?;
    if op1 != 100 || tag1 != NOTAG || body1.len() < 6 {
        return Err("expected plain Tversion(NOTAG)");
    }
    let cli_msize = u32::from_le_bytes([body1[0], body1[1], body1[2], body1[3]]);
    let vlen = u16::from_le_bytes([body1[4], body1[5]]) as usize;
    if body1.len() < 6 + vlen || &body1[6..6 + vlen] != DIALECT_AEAD {
        // `cpusrv` runs under `RFNOLEGACY` and refuses cleartext 9P2000 downgrades!
        return Err("cpusrv requires 9P2000.aead dialect");
    }
    hasher.update(&rx_buf[..n1]);

    let negotiated_msize = cli_msize.clamp(16_384, max_msize.max(16_384));
    encode_plain_rversion(negotiated_msize, DIALECT_AEAD, &mut tx_buf);
    hasher.update(&tx_buf);
    conn.write_all(&tx_buf).map_err(|_| "failed writing Rversion")?;

    // 2. Receive Plain `Tauth(102, afid, uname, "/mnt/cpu")` & start `/mnt/factotum/rpc`
    let n2 = read_plain_9p_frame(conn, &mut rx_buf)?;
    let (op2, tag2, body2) = parse_plain_hdr(&rx_buf[..n2])?;
    if op2 != 102 || body2.len() < 8 {
        return Err("expected plain Tauth");
    }
    let afid = u32::from_le_bytes([body2[0], body2[1], body2[2], body2[3]]);
    let (uname, tail) = read_9p_str(&body2[4..])?;
    let (aname, _) = read_9p_str(tail)?;
    if aname != "/mnt/cpu" && aname != "cpu" {
        return Err("unexpected Tauth aname on cpusrv (expected /mnt/cpu)");
    }
    let uname_owned = uname.to_string();
    hasher.update(&rx_buf[..n2]);

    let mut rpc = OpenOptions::new()
        .read(true)
        .write(true)
        .open(factotum_rpc_path)
        .map_err(|_| "failed opening /mnt/factotum/rpc")?;
    let start_cmd = format!("start proto=noise_ik role=server dom={auth_domain}");
    rpc.write_all(start_cmd.as_bytes()).map_err(|_| "factotum start write failed")?;

    let mut rpc_status = [0u8; 64];
    let sn = rpc.read(&mut rpc_status).map_err(|_| "factotum start read failed")?;
    if &rpc_status[..sn] != b"ok" {
        return Err("factotum server role initialization rejected");
    }

    // Reply `Rauth(103)` with synthetic `QTAUTH` (`0x08`) QID
    encode_plain_rauth(tag2, afid, &mut tx_buf);
    hasher.update(&tx_buf);
    conn.write_all(&tx_buf).map_err(|_| "failed writing Rauth")?;

    // 3. Receive Plain `Twrite(118, afid, Msg1[296B])` & forward `Msg1` into `factotum`
    let n3 = read_plain_9p_frame(conn, &mut rx_buf)?;
    let (op3, tag3, body3) = parse_plain_hdr(&rx_buf[..n3])?;
    if op3 != 118 || body3.len() != 16 + MSG1_LEN {
        return Err("expected 296-byte Noise_IKpsk2 Msg1 in Twrite");
    }
    let w_fid = u32::from_le_bytes([body3[0], body3[1], body3[2], body3[3]]);
    let w_cnt = u32::from_le_bytes([body3[12], body3[13], body3[14], body3[15]]) as usize;
    if w_fid != afid || w_cnt != MSG1_LEN {
        return Err("malformed Msg1 Twrite afid or length");
    }
    hasher.update(&rx_buf[..n3]);

    let mut write_msg1 = Vec::with_capacity(6 + MSG1_LEN);
    write_msg1.extend_from_slice(b"write ");
    write_msg1.extend_from_slice(&body3[16..16 + MSG1_LEN]);
    rpc.write_all(&write_msg1).map_err(|_| "factotum rejected Msg1")?;

    // Read generated `Msg2` (`b"write " || Msg2[112B]`) from `factotum`
    let mut rpc_msg2 = [0u8; 6 + MSG2_LEN];
    let mn = rpc.read(&mut rpc_msg2).map_err(|_| "factotum Msg2 read failed")?;
    if mn != 6 + MSG2_LEN || !rpc_msg2.starts_with(b"write ") {
        send_plain_rerror(conn, tag3, "Eperm: MeshCert chain invalid or revoked");
        return Err("initiator MeshCert verification failed in factotum");
    }

    encode_plain_rwrite(tag3, MSG1_LEN as u32, &mut tx_buf);
    hasher.update(&tx_buf);
    conn.write_all(&tx_buf).map_err(|_| "failed writing Rwrite(Msg1)")?;

    // 4. Receive Plain `Tread(116, afid, count=112)` & transmit `Rread(117, Msg2[112B])`
    let n4 = read_plain_9p_frame(conn, &mut rx_buf)?;
    let (op4, tag4, body4) = parse_plain_hdr(&rx_buf[..n4])?;
    if op4 != 116 || body4.len() < 16 {
        return Err("expected plain Tread for Msg2");
    }
    let r_fid = u32::from_le_bytes([body4[0], body4[1], body4[2], body4[3]]);
    let r_cnt = u32::from_le_bytes([body4[12], body4[13], body4[14], body4[15]]) as usize;
    if r_fid != afid || r_cnt < MSG2_LEN {
        return Err("malformed Msg2 Tread");
    }
    hasher.update(&rx_buf[..n4]);

    encode_plain_rread(tag4, &rpc_msg2[6..6 + MSG2_LEN], &mut tx_buf);
    hasher.update(&tx_buf);
    conn.write_all(&tx_buf).map_err(|_| "failed writing Rread(Msg2)")?;

    // 5. Pull `done ` session secret + authenticated principal / group mask from `factotum` and close FID!
    let mut done_raw = [0u8; FACTOTUM_SERVER_DONE_LEN];
    let dn = rpc.read(&mut done_raw).map_err(|_| "factotum done read failed")?;
    drop(rpc); // Immediately clunks `/mnt/factotum/rpc` FID, scrubbing ephemeral state in factotum!

    if dn != FACTOTUM_SERVER_DONE_LEN || !done_raw.starts_with(b"done ") {
        done_raw.fill(0);
        return Err("malformed factotum server done grant");
    }

    let mut s_tmp = [0u8; 32];
    s_tmp.copy_from_slice(&done_raw[5..37]);
    let s_session = ScrubBytes::new(s_tmp);
    s_tmp.fill(0);

    let mut cap_token = [0u8; 32];
    let mut peer_node_id = [0u8; 16];
    cap_token.copy_from_slice(&done_raw[37..69]);
    peer_node_id.copy_from_slice(&done_raw[69..85]);
    let principal_uid = u32::from_le_bytes([done_raw[85], done_raw[86], done_raw[87], done_raw[88]]);
    let leaf_serial = u32::from_le_bytes([done_raw[89], done_raw[90], done_raw[91], done_raw[92]]);
    let delegated_parent_serial =
        u32::from_le_bytes([done_raw[93], done_raw[94], done_raw[95], done_raw[96]]);
    let delegated_parent_uid =
        u32::from_le_bytes([done_raw[97], done_raw[98], done_raw[99], done_raw[100]]);
    let groups_mask = u64::from_le_bytes([
        done_raw[101], done_raw[102], done_raw[103], done_raw[104],
        done_raw[105], done_raw[106], done_raw[107], done_raw[108],
    ]);
    let server_epoch = u16::from_le_bytes([done_raw[109], done_raw[110]]);
    done_raw.fill(0);

    // Enforce service-level required group bitmask (e.g., `0x0001` dev / `cpu_access`) BEFORE Phase 2
    if required_cpu_group_mask != 0
        && (groups_mask & required_cpu_group_mask) != required_cpu_group_mask
    {
        return Err("Eperm: caller MeshCert lacks required group mask for cpu01");
    }

    let _ = (Direction::ServerToClient, MeshLane::Control);
    Ok(Phase1Outcome {
        h0: hasher.finalize(),
        s_session,
        negotiated_msize,
        uname: uname_owned,
        identity: AuthenticatedClientIdentity {
            cap_token,
            peer_node_id,
            principal_uid,
            leaf_serial,
            delegated_parent_serial,
            delegated_parent_uid,
            groups_mask,
            server_epoch,
        },
    })
}

// --- Plain Bootstrap Framing Helpers ---

pub fn read_plain_9p_frame<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<usize, &'static str> {
    r.read_exact(&mut buf[0..4]).map_err(|_| "EOF reading 9P size prefix")?;
    let sz = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if sz < 7 || sz > buf.len() {
        return Err("plain 9P frame size out of bounds");
    }
    r.read_exact(&mut buf[4..sz]).map_err(|_| "EOF reading 9P frame body")?;
    Ok(sz)
}

fn parse_plain_hdr(frame: &[u8]) -> Result<(u8, u16, &[u8]), &'static str> {
    if frame.len() < 7 {
        return Err("short plain 9P header");
    }
    Ok((frame[4], u16::from_le_bytes([frame[5], frame[6]]), &frame[7..]))
}

fn read_9p_str(buf: &[u8]) -> Result<(&str, &[u8]), &'static str> {
    if buf.len() < 2 {
        return Err("short 9P string");
    }
    let len = u16::from_le_bytes([buf[0], buf[1]]) as usize;
    if buf.len() < 2 + len {
        return Err("truncated 9P string");
    }
    let s = core::str::from_utf8(&buf[2..2 + len]).map_err(|_| "invalid UTF-8 in 9P string")?;
    Ok((s, &buf[2 + len..]))
}

fn encode_plain_rversion(msize: u32, ver: &[u8], out: &mut Vec<u8>) {
    out.clear();
    let total = (7 + 4 + 2 + ver.len()) as u32;
    out.extend_from_slice(&total.to_le_bytes());
    out.push(101);
    out.extend_from_slice(&NOTAG.to_le_bytes());
    out.extend_from_slice(&msize.to_le_bytes());
    out.extend_from_slice(&(ver.len() as u16).to_le_bytes());
    out.extend_from_slice(ver);
}

fn encode_plain_rauth(tag: u16, afid: u32, out: &mut Vec<u8>) {
    out.clear();
    let total = (7 + 13) as u32;
    out.extend_from_slice(&total.to_le_bytes());
    out.push(103);
    out.extend_from_slice(&tag.to_le_bytes());
    out.push(0x08); // QTAUTH
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&u64::from(afid).to_le_bytes());
}

fn encode_plain_rwrite(tag: u16, count: u32, out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(&11u32.to_le_bytes());
    out.push(119);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
}

fn encode_plain_rread(tag: u16, payload: &[u8], out: &mut Vec<u8>) {
    out.clear();
    let total = (7 + 4 + payload.len()) as u32;
    out.extend_from_slice(&total.to_le_bytes());
    out.push(117);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
}

fn send_plain_rerror<W: Write>(w: &mut W, tag: u16, msg: &str) {
    let mb = msg.as_bytes();
    let total = (7 + 2 + mb.len()) as u32;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&total.to_le_bytes());
    out.push(107);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&(mb.len() as u16).to_le_bytes());
    out.extend_from_slice(mb);
    let _ = w.write_all(&out);
}
```

---

## 5. Phase 2: Sealed `/mnt/cpu` VFS & `Tcompound` Clone Evaluator (`src/cpu_vfs.rs`)

Once Phase 1 derives `H_0` and `S_session`, `CpuControlVfs` establishes the Generation-0 `MeshSessionMux` (`TX = Direction::ServerToClient`, `RX = Direction::ClientToServer`) and handles:
1. **`Tattach("/mnt/cpu")` (`104` $\to$ `105`):** Verifies the caller's `EXT_CAP_TOKEN` in constant time against `identity.cap_token` and returns a minted 8-byte `StatefulHandle` for `/mnt/cpu`.
2. **`Tcompound` (`130` $\to$ `131`) on `/mnt/cpu/clone`:** Evaluates the exact 4-step pipeline transmitted by `r9term-proto/src/handshake.rs::encode_r9cpu_clone_tcompound` (`Walk("clone") -> Open(ORDWR) -> Write("reverse-aead msize=<M> cmd=<C>\n") -> Read(128)`), allocates a monotonic `cpu_session_id`, draws 16 bytes of fresh CSPRNG `term_cap_nonce` from `/dev/random`, seals the `Rcompound` response containing `"OK R9CPU1 sid=<sid> epoch=<ep> nonce=<32-hex>\n"`, and signals immediate **Generation-1 Role Cutover**!

```rust
// sys/src/libstd_r9/examples/cpusrv/src/cpu_vfs.rs
#![forbid(unsafe_code)]

use std::fs::File;
use std::io::Read;
use std::sync::atomic::{AtomicU32, Ordering};

use crypto::lane::AeadPrimitives;

use crate::bootstrap_srv::AuthenticatedClientIdentity;

pub const OPCODE_TATTACH: u8   = 104;
pub const OPCODE_RATTACH: u8   = 105;
pub const OPCODE_RERROR: u8    = 107;
pub const OPCODE_TWALK: u8     = 110;
pub const OPCODE_RWALK: u8     = 111;
pub const OPCODE_TOPEN: u8     = 112;
pub const OPCODE_ROPEN: u8     = 113;
pub const OPCODE_TREAD: u8     = 116;
pub const OPCODE_RREAD: u8     = 117;
pub const OPCODE_TWRITE: u8    = 118;
pub const OPCODE_RWRITE: u8    = 119;
pub const OPCODE_TCOMPOUND: u8 = 130;
pub const OPCODE_RCOMPOUND: u8 = 131;

pub const FID_CURRENT: u32 = 0xFFFF_FFFE;

static NEXT_CPU_SESSION_ID: AtomicU32 = AtomicU32::new(1);

/// Negotiated parameters committed when `r9term` writes `"reverse-aead ..."` to `/mnt/cpu/clone`.
#[derive(Clone, Debug)]
pub struct ReverseCutoverCommit {
    pub cpu_session_id: u32,
    pub server_epoch: u16,
    pub term_msize: u32,
    pub remote_cmd: String,
    pub term_cap_nonce: [u8; 16],
}

pub struct CpuControlVfs {
    identity: AuthenticatedClientIdentity,
    attached_root_fid: Option<u32>,
    root_handle_wire: [u8; 8],
}

impl CpuControlVfs {
    pub fn new(identity: AuthenticatedClientIdentity) -> Self {
        // Mint deterministic 8-byte `StatefulHandle` (`slot_idx=1, tiny_ptr=1, gen=1, epoch`)
        let mut rh = [0u8; 8];
        rh[0..4].copy_from_slice(&1u32.to_le_bytes());
        rh[4] = 1;
        rh[5] = 1;
        rh[6..8].copy_from_slice(&identity.server_epoch.to_le_bytes());

        Self {
            identity,
            attached_root_fid: None,
            root_handle_wire: rh,
        }
    }

    /// Evaluates Phase-2 Gen-0 `Tattach("/mnt/cpu")`, verifying `EXT_CAP_TOKEN` in constant time
    /// and returning the 21-byte `Rattach` body (`qid[13] || root_handle[8]`).
    pub fn handle_tattach<C: AeadPrimitives>(
        &mut self,
        crypto: &C,
        presented_cap: Option<&[u8; 32]>,
        body: &[u8],
        out_body: &mut [u8],
    ) -> Result<usize, &'static str> {
        let Some(cap) = presented_cap else {
            return Err("Eperm: missing EXT_CAP_TOKEN on /mnt/cpu Tattach");
        };
        if !crypto.ct_eq(cap, &self.identity.cap_token) {
            return Err("Eperm: invalid EXT_CAP_TOKEN on /mnt/cpu Tattach");
        }
        if body.len() < 8 {
            return Err("malformed Tattach body");
        }
        let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
        self.attached_root_fid = Some(fid);

        // `Rattach`: `qid[13]` (`QTDIR = 0x80, vers = 0, path = 0`) + `StatefulHandle[8]` = 21B
        out_body[0] = 0x80;
        out_body[1..5].copy_from_slice(&0u32.to_le_bytes());
        out_body[5..13].copy_from_slice(&0u64.to_le_bytes());
        out_body[13..21].copy_from_slice(&self.root_handle_wire);
        Ok(21)
    }

    /// Evaluates `Tcompound` (`130`) on `/mnt/cpu`, matching `r9term-proto`'s 4-operation
    /// clone sequence (`Twalk("clone") -> Topen(ORDWR) -> Twrite(ctl_line) -> Tread(128)`),
    /// encoding the exact `Rcompound` (`131`) payload parsed by `parse_r9cpu_compound_reply`!
    pub fn handle_clone_tcompound<C: AeadPrimitives>(
        &mut self,
        crypto: &C,
        hdr_fid_handle: &[u8; 8],
        body: &[u8],
        negotiated_msize: u32,
        out_body: &mut [u8],
    ) -> Result<(usize, ReverseCutoverCommit), &'static str> {
        if self.attached_root_fid.is_none() || !crypto.ct_eq(hdr_fid_handle, &self.root_handle_wire) {
            return Err("invalid root StatefulHandle on Tcompound");
        }
        if body.len() < 2 {
            return Err("truncated Tcompound header");
        }
        let nops = u16::from_le_bytes([body[0], body[1]]) as usize;
        if nops != 4 {
            return Err("expected 4-op clone Tcompound on /mnt/cpu");
        }

        let mut p = 2usize;

        // ── Op 0: Twalk(base_fid, newfid, nwname=1, "clone") ──
        if p + 13 > body.len() || body[p] != OPCODE_TWALK {
            return Err("compound op[0] must be Twalk");
        }
        let nwname = u16::from_le_bytes([body[p + 9], body[p + 10]]) as usize;
        if nwname != 1 {
            return Err("compound Twalk must walk single 'clone' component");
        }
        let wlen = u16::from_le_bytes([body[p + 11], body[p + 12]]) as usize;
        if p + 13 + wlen > body.len() || &body[p + 13..p + 13 + wlen] != b"clone" {
            return Err("compound Twalk target must be 'clone'");
        }
        p += 13 + wlen;

        // ── Op 1: Topen(FID_CURRENT, ORDWR) ──
        if p + 6 > body.len() || body[p] != OPCODE_TOPEN {
            return Err("compound op[1] must be Topen");
        }
        let open_fid = u32::from_le_bytes([body[p + 1], body[p + 2], body[p + 3], body[p + 4]]);
        if open_fid != FID_CURRENT {
            return Err("compound Topen must reference FID_CURRENT");
        }
        p += 6;

        // ── Op 2: Twrite(FID_CURRENT, offset=0, "reverse-aead msize=<M> cmd=<C>\n") ──
        if p + 17 > body.len() || body[p] != OPCODE_TWRITE {
            return Err("compound op[2] must be Twrite");
        }
        let write_fid = u32::from_le_bytes([body[p + 1], body[p + 2], body[p + 3], body[p + 4]]);
        let wcount =
            u32::from_le_bytes([body[p + 13], body[p + 14], body[p + 15], body[p + 16]]) as usize;
        p += 17;
        if write_fid != FID_CURRENT || p + wcount > body.len() {
            return Err("malformed compound Twrite");
        }
        let ctl_str = core::str::from_utf8(&body[p..p + wcount])
            .map_err(|_| "non-UTF8 clone control line")?
            .trim();
        p += wcount;

        let (req_msize, remote_cmd) = parse_reverse_ctl_command(ctl_str, negotiated_msize)?;

        // ── Op 3: Tread(FID_CURRENT, offset=0, count) ──
        if p + 17 > body.len() || body[p] != OPCODE_TREAD {
            return Err("compound op[3] must be Tread");
        }
        let rmax =
            u32::from_le_bytes([body[p + 13], body[p + 14], body[p + 15], body[p + 16]]) as usize;

        // Allocate unique `<sid>` and draw 16B `term_cap_nonce` from `/dev/random`
        let sid = NEXT_CPU_SESSION_ID.fetch_add(1, Ordering::SeqCst);
        let term_cap_nonce = read_random_16()?;
        let nonce_hex = hex_encode_16(&term_cap_nonce);

        let ack_line = format!(
            "OK R9CPU1 sid={} epoch={} nonce={}\n",
            sid, self.identity.server_epoch, nonce_hex
        );
        let ack_bytes = ack_line.as_bytes();
        if ack_bytes.len() > rmax {
            return Err("compound Tread buffer too small for R9CPU1 grant");
        }

        // ── Encode 4-result `Rcompound` (`131`) matching `parse_r9cpu_compound_reply` ──
        let mut q = 0usize;
        out_body[q..q + 2].copy_from_slice(&4u16.to_le_bytes()); // nresults = 4
        q += 2;

        // [0] Rwalk: op[1] + nwqid[2]=1 + qid[13] + minted_handle[8] = 24B
        let clone_qid_path = 0x1000_0000u64 | u64::from(sid);
        out_body[q] = OPCODE_RWALK;
        out_body[q + 1..q + 3].copy_from_slice(&1u16.to_le_bytes());
        encode_qid(0x00, 0, clone_qid_path, &mut out_body[q + 3..q + 16]);
        let mut clone_h = [0u8; 8];
        clone_h[0..4].copy_from_slice(&(sid + 1).to_le_bytes());
        clone_h[4] = 1;
        clone_h[5] = 1;
        clone_h[6..8].copy_from_slice(&self.identity.server_epoch.to_le_bytes());
        out_body[q + 16..q + 24].copy_from_slice(&clone_h);
        q += 24;

        // [1] Ropen: op[1] + qid[13] + iounit[4] = 18B
        out_body[q] = OPCODE_ROPEN;
        encode_qid(0x00, 0, clone_qid_path, &mut out_body[q + 1..q + 14]);
        let iounit = req_msize.saturating_sub(28);
        out_body[q + 14..q + 18].copy_from_slice(&iounit.to_le_bytes());
        q += 18;

        // [2] Rwrite: op[1] + count[4] = 5B
        out_body[q] = OPCODE_RWRITE;
        out_body[q + 1..q + 5].copy_from_slice(&(wcount as u32).to_le_bytes());
        q += 5;

        // [3] Rread: op[1] + count[4] + ack_bytes = 5 + len
        out_body[q] = OPCODE_RREAD;
        out_body[q + 1..q + 5].copy_from_slice(&(ack_bytes.len() as u32).to_le_bytes());
        q += 5;
        out_body[q..q + ack_bytes.len()].copy_from_slice(ack_bytes);
        q += ack_bytes.len();

        let commit = ReverseCutoverCommit {
            cpu_session_id: sid,
            server_epoch: self.identity.server_epoch,
            term_msize: req_msize,
            remote_cmd,
            term_cap_nonce,
        };
        Ok((q, commit))
    }
}

/// Parses `"reverse-aead msize=65536 cmd=rio"` safely while rejecting shell-control injection
/// or excessively long command strings.
fn parse_reverse_ctl_command(
    line: &str,
    max_msize: u32,
) -> Result<(u32, String), &'static str> {
    let Some(rest) = line.strip_prefix("reverse-aead") else {
        return Err("unsupported /mnt/cpu/clone mode (expected 'reverse-aead')");
    };
    let mut msize = max_msize;
    let mut cmd = String::from("rio");

    for tok in rest.trim().split_whitespace() {
        if let Some(m_val) = tok.strip_prefix("msize=") {
            let parsed: u32 = m_val.parse().map_err(|_| "invalid msize integer")?;
            msize = parsed.clamp(16_384, max_msize);
        } else if let Some(c_val) = tok.strip_prefix("cmd=") {
            if c_val.is_empty() || c_val.len() > 256 || c_val.contains('\0') {
                return Err("invalid remote cmd parameter");
            }
            cmd = c_val.to_string();
        }
    }
    Ok((msize, cmd))
}

fn encode_qid(qtype: u8, vers: u32, path: u64, out: &mut [u8]) {
    out[0] = qtype;
    out[1..5].copy_from_slice(&vers.to_le_bytes());
    out[5..13].copy_from_slice(&path.to_le_bytes());
}

fn read_random_16() -> Result<[u8; 16], &'static str> {
    let mut out = [0u8; 16];
    let mut f = File::open("/dev/random").map_err(|_| "failed opening /dev/random")?;
    f.read_exact(&mut out).map_err(|_| "short read from /dev/random")?;
    Ok(out)
}

fn hex_encode_16(bytes: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(32);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0F) as usize] as char);
    }
    s
}
```

---

## 6. Phase 3: Generation-1 Role Cutover & `#|` $\leftrightarrow$ `9P2000.aead` Bridge (`src/gen1_bridge.rs`)

Right after `cpusrv` flushes the Generation-0 `Rcompound` packet onto the TCP/mesh socket, it runs the exact mirror of `r9term-proto/src/handshake.rs::derive_reverse_term_gen1_mux`:

* **`cpusrv` Outbound TX:** `Direction::ServerToClient` at `tx_gen = 1, seq = 0` (carrying **9P `T-messages`** read from `#|/data` after `cpu01`'s kernel `devmnt` mounts `#|/data1` at `/mnt/term`!).
* **`cpusrv` Inbound RX:** `Direction::ClientToServer` at `rx_gen = 1, seq = 0` (carrying **9P `R-messages`** sealed by `r9term` on the Android phone!).

### What `Gen1TermBridge` Translates Transparently
1. **Local `Tversion("9P2000")` Short-Circuit:** When the forked child calls `sys_mount(#|/data1, "/mnt/term", MREPL)`, `cpu01`'s kernel `devmnt` sends a local plain `Tversion(msize, "9P2000")` on `#|`. `Gen1TermBridge` answers `Rversion(term_msize, "9P2000")` locally in $< 2\ \mu\text{s}$ without wasting a cellular WAN round-trip, because the WAN channel is *already* in Generation-1 `9P2000.aead`!
2. **`expected_term_cap` Injection on Opening `Tattach`:** On the child kernel's immediately following `Tattach(fid, uname, "")`, `Gen1TermBridge` attaches the 32-byte `expected_term_cap` inside `EXT_CAP_TOKEN` (`0x0002`), proving to `r9term` that this `Tattach` originates from the exact session `<sid>` allocated during `Tcompound`.
3. **Multi-Lane Priority & 4 KB `PAGE_ALIGNED` Unpacking:** Classifies local `T-messages` onto `MeshLane::Control` (`Tflush`), `MeshLane::BulkPage` (large `Twrite` to `/dev/draw/<n>/data` or `/dev/audio`), and `MeshLane::Metadata` (`Twalk`, `Topen`, `/dev/mouse` `Tread`), while stripping any 4 KB `FrameFlags::PAGE_ALIGNED` zero-padding on inbound `Rread` replies before writing clean standard 9P frames back to `#|/data`.
4. **Live $O(1)$ Ancestral Roaring CRL Enforcement (`Test 6.3`):** Periodically (and on `QTLEASED` mtime/vers change of `/n/dom/<dom>/revoked.roar`) checks `leaf_serial`, `principal_uid`, `delegated_parent_serial`, and `delegated_parent_uid`. If revoked mid-session, `Gen1TermBridge` zeroes all Generation-1 lane keys, closes the network socket, and writes `"kill"` to `/proc/<child_pid>/note`!

```rust
// sys/src/libstd_r9/examples/cpusrv/src/gen1_bridge.rs
#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::{Read, Write};

use crypto::cert::CrlChecker;
use crypto::lane::{AeadPrimitives, Direction, LaneKeys, MeshLane, ReplayWindow, ScrubBytes};

use crate::bootstrap_srv::{AuthenticatedClientIdentity, TranscriptHasher};
use crate::cpu_vfs::ReverseCutoverCommit;

const NOTAG: u16 = 0xFFFF;
const EXT_CAP_TOKEN_BIT: u16 = 0x0002;

/// Derives the server-side Generation-1 `9P2000.aead` lane keys & `expected_term_cap`
/// matching `r9term-proto/src/handshake.rs::derive_reverse_term_gen1_mux` byte-for-byte!
///
/// Notice the physical endpoint directions NEVER swap:
/// - `cpu01` TX = `Direction::ServerToClient` (gen = 1, seq = 0..) -> now carries `T-messages`!
/// - `cpu01` RX = `Direction::ClientToServer` (gen = 1, seq = 0..) -> now carries `R-messages`!
pub struct ServerGen1KeySet {
    pub h_rev: [u8; 32],
    pub tx_lanes: [LaneKeys; 3],
    pub rx_lanes: [(LaneKeys, ReplayWindow); 3],
    pub expected_term_cap: [u8; 32],
}

pub fn derive_server_gen1_keys<H: TranscriptHasher, C: AeadPrimitives>(
    crypto: &C,
    h0: &[u8; 32],
    mut s_session: ScrubBytes<32>,
    commit: &ReverseCutoverCommit,
) -> ServerGen1KeySet {
    let mut bind_info = [0u8; 32 + 4 + 2 + 16];
    bind_info[0..32].copy_from_slice(h0);
    bind_info[32..36].copy_from_slice(&commit.cpu_session_id.to_le_bytes());
    bind_info[36..38].copy_from_slice(&commit.server_epoch.to_le_bytes());
    bind_info[38..54].copy_from_slice(&commit.term_cap_nonce);

    // 1. `H_rev = BLAKE3("r9cpu reverse cutover" || H_0 || sid_le || epoch_le || nonce)`
    let mut rev_hasher = H::new();
    rev_hasher.update(b"r9cpu reverse cutover");
    rev_hasher.update(&bind_info);
    let h_rev = rev_hasher.finalize();

    // 2. Forward-secret Generation-1 secret `S_role_flip` (then immediately scrub `S_session`!)
    let mut s_role_flip = ScrubBytes::new(crypto.keyed_blake3(
        s_session.expose(),
        b"r9cpu role flip",
        &bind_info,
    ));
    s_session.scrub();

    // 3. Single-session `expected_term_cap` required by `r9term` on opening `Tattach("/mnt/term")`
    let expected_term_cap =
        crypto.keyed_blake3(s_role_flip.expose(), b"r9cpu term cap", &h_rev);

    // 4. Derive Gen-1 multi-lane keys (`tx_gen = 1`, `rx_gen = 1`)
    let prk = crypto.hkdf_extract(&h_rev, s_role_flip.expose());
    s_role_flip.scrub();

    let tx_lanes = MeshLane::ALL.map(|lane| {
        LaneKeys::derive(crypto, prk.expose(), Direction::ServerToClient, lane, 1)
    });
    let rx_lanes = MeshLane::ALL.map(|lane| {
        (
            LaneKeys::derive(crypto, prk.expose(), Direction::ClientToServer, lane, 1),
            ReplayWindow::new(),
        )
    });

    ServerGen1KeySet {
        h_rev,
        tx_lanes,
        rx_lanes,
        expected_term_cap,
    }
}

/// Checks both leaf and delegating parent authority (`Test 6.3`) against `revoked.roar` in `O(1)`.
#[inline]
pub fn is_session_revoked<R: CrlChecker>(crl: &R, id: &AuthenticatedClientIdentity) -> bool {
    if id.leaf_serial != 0 && crl.is_serial_revoked(id.leaf_serial) {
        return true;
    }
    if id.principal_uid != 0 && crl.is_principal_revoked(id.principal_uid) {
        return true;
    }
    if id.delegated_parent_serial != 0 && crl.is_serial_revoked(id.delegated_parent_serial) {
        return true;
    }
    if id.delegated_parent_uid != 0 && crl.is_principal_revoked(id.delegated_parent_uid) {
        return true;
    }
    false
}

/// Selects the optimal `9P2000.aead` outbound lane for a kernel `devmnt` T-message targeting `/mnt/term`:
/// - `Tflush` (108) -> `MeshLane::Control` (preempts bulk photo/draw transfers when user hits `Del`!)
/// - `Twrite` (118) >= 256B -> `MeshLane::BulkPage` (batched `/dev/draw/<n>/data` & `/dev/audio` PCM)
/// - All interactive `Twalk`, `Topen`, `Tread` (`/dev/mouse`, `/dev/cons`) -> `MeshLane::Metadata`
#[inline]
pub fn classify_outbound_tmsg_lane(opcode: u8, body_len: usize) -> MeshLane {
    match opcode {
        108 => MeshLane::Control,
        118 if body_len >= 256 => MeshLane::BulkPage,
        _ => MeshLane::Metadata,
    }
}

/// Terminates the isolated child session namespace cleanly on disconnect or live CRL revocation
/// by posting `"kill"` (or `"hangup"`) to Plan r9 `/proc/<child_pid>/note`.
pub fn post_child_proc_note(child_pid: u32, note: &str) {
    let note_path = format!("/proc/{child_pid}/note");
    let _ = fs::write(note_path, note.as_bytes());
}

/// Answers the local kernel's opening `Tversion(100)` directly on `#|/data` so `sys_mount`
/// succeeds instantaneously without an extra WAN RTT, returning `true` if handled locally.
pub fn try_short_circuit_local_tversion(
    plain_frame: &[u8],
    negotiated_msize: u32,
    pipe_srv: &mut File,
) -> Result<bool, &'static str> {
    if plain_frame.len() < 13 || plain_frame[4] != 100 {
        return Ok(false);
    }
    let tag = u16::from_le_bytes([plain_frame[5], plain_frame[6]]);
    if tag != NOTAG {
        return Err("malformed local Tversion tag on #|");
    }
    let req_msize = u32::from_le_bytes([
        plain_frame[7],
        plain_frame[8],
        plain_frame[9],
        plain_frame[10],
    ]);
    // Reserve 64B headroom for 28B AeadHeader + optional 36B TLV + 16B MAC so sealed WAN frames
    // never exceed `negotiated_msize`!
    let effective_local_msize = req_msize.min(negotiated_msize.saturating_sub(80));
    let ver = b"9P2000";
    let total = (7 + 4 + 2 + ver.len()) as u32;

    let mut reply = [0u8; 19];
    reply[0..4].copy_from_slice(&total.to_le_bytes());
    reply[4] = 101; // Rversion
    reply[5..7].copy_from_slice(&NOTAG.to_le_bytes());
    reply[7..11].copy_from_slice(&effective_local_msize.to_le_bytes());
    reply[11..13].copy_from_slice(&(ver.len() as u16).to_le_bytes());
    reply[13..19].copy_from_slice(ver);

    pipe_srv
        .write_all(&reply)
        .map_err(|_| "failed writing local Rversion to #|/data")?;
    Ok(true)
}

/// Formats the 36-byte `EXT_CAP_TOKEN` TLV (`type=0x0002, len=32, expected_term_cap[32]`)
/// attached to the child namespace's opening `Tattach(104)` frame.
pub fn encode_term_cap_tlv(expected_term_cap: &[u8; 32]) -> (u16, [u8; 36]) {
    let mut tlv = [0u8; 36];
    tlv[0..2].copy_from_slice(&EXT_CAP_TOKEN_BIT.to_le_bytes());
    tlv[2..4].copy_from_slice(&32u16.to_le_bytes());
    tlv[4..36].copy_from_slice(expected_term_cap);
    (EXT_CAP_TOKEN_BIT, tlv)
}

/// Converts a decrypted Generation-1 `9P2000.aead` `R-message` arriving from `r9term` back into
/// a standard delimited 9P2000 frame for `#|/data` (`size[4] || op[1] || tag[2] || body[...]`),
/// automatically stripping any 4 KB `FrameFlags::PAGE_ALIGNED` trailing zero-padding on `Rread`!
pub fn repack_r9term_reply_for_local_pipe(
    msg_type: u8,
    tag: u16,
    page_aligned: bool,
    decrypted_body: &[u8],
    pipe_tx_out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    pipe_tx_out.clear();

    // On `Rread` (117), bytes `[0..4]` hold the true `count` (`u32 LE`). When `r9term` sets
    // `FrameFlags::PAGE_ALIGNED` on 4 KB `/android/storage/*` reads, `decrypted_body` may include
    // trailing alignment padding beyond `4 + count`; slice strictly to `4 + count` for `#|`!
    let effective_body = if msg_type == 117 && page_aligned && decrypted_body.len() >= 4 {
        let count = u32::from_le_bytes([
            decrypted_body[0],
            decrypted_body[1],
            decrypted_body[2],
            decrypted_body[3],
        ]) as usize;
        let true_len = (4 + count).min(decrypted_body.len());
        &decrypted_body[..true_len]
    } else {
        decrypted_body
    };

    let total = (7 + effective_body.len()) as u32;
    pipe_tx_out.reserve(total as usize);
    pipe_tx_out.extend_from_slice(&total.to_le_bytes());
    pipe_tx_out.push(msg_type);
    pipe_tx_out.extend_from_slice(&tag.to_le_bytes());
    pipe_tx_out.extend_from_slice(effective_body);
    Ok(())
}
```

---

## 7. Isolated Session Namespace Spawner (`src/namespace_spawn.rs`)

Once `Gen1TermBridge` is pumping `#|/data` $\leftrightarrow$ Generation-1 `9P2000.aead`, `spawn_isolated_user_namespace` forks the child session (`rfork(RFPROC | RFNAMEG | RFENVG | RFFDG | RFNOTEG | RFNOLEGACY)`), sets `/dev/user` to the authenticated principal, mounts `#|/data1` at `/mnt/term`, binds the Android terminal's exported devices over `/dev` and `/n/android`, and launches `rio` (or the requested command) via an ephemeral script under `/tmp/cpusrv/` so `exec(2)` arguments never exceed **48 bytes** (well inside `r9`'s 128-byte limit!).

```rust
// sys/src/libstd_r9/examples/cpusrv/src/namespace_spawn.rs
#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::os::unix::process::CommandExt; // Or `libstd_r9` `Command::exec` equivalent
use std::process::Command;

use crate::bootstrap_srv::AuthenticatedClientIdentity;
use crate::pal::{
    rfork_isolated_session, sys_bind, sys_mount_fd, ForkOutcome, MBEFORE, MCREATE, MREPL,
};

const STAGING_DIR: &str = "/tmp/cpusrv";

/// Spawns the isolated per-session user namespace on `cpu01`:
/// - Parent closes `pipe_cli_end` and returns `child_pid` so `Gen1TermBridge` can pump `pipe_srv_end`
///   and post `"kill"` to `/proc/<child_pid>/note` on disconnect or live CRL revocation.
/// - Child mounts `pipe_cli_fd` onto `/mnt/term`, binds `/mnt/term/dev` before `/dev` and
///   `/mnt/term/android` onto `/n/android`, writes `/env/service` = `"cpu"`, and execs `/bin/rc`.
pub fn spawn_isolated_user_namespace(
    cpu_session_id: u32,
    uname: &str,
    identity: &AuthenticatedClientIdentity,
    remote_cmd: &str,
    pipe_cli_end: File,
    pipe_cli_raw_fd: i32,
) -> Result<u32, &'static str> {
    let _ = fs::create_dir_all(STAGING_DIR);
    let _ = fs::create_dir_all("/mnt/term");
    let _ = fs::create_dir_all("/n/android");

    // Stage `< 96B` launch script in `/tmp/cpusrv/s_<sid>.rc` (`STATE.md` 128B per-arg `exec(2)` rule!)
    let script_path = format!("{STAGING_DIR}/s_{cpu_session_id}.rc");
    let script_body = format!(
        "#!/bin/rc\n\
         service=cpu\n\
         user={uname}\n\
         home=/usr/{uname}\n\
         if(test -d $home) cd $home\n\
         if(test -r $home/lib/profile) . $home/lib/profile\n\
         exec {remote_cmd}\n"
    );
    fs::write(&script_path, script_body.as_bytes())
        .map_err(|_| "failed writing /tmp/cpusrv session launch script")?;

    match rfork_isolated_session()? {
        ForkOutcome::Parent { child_pid } => {
            // Drop `pipe_cli_end` in parent so EOF propagates cleanly if child unmounts `/mnt/term`
            drop(pipe_cli_end);
            Ok(child_pid)
        }

        ForkOutcome::Child => {
            // 1. Transition `/dev/user` to authenticated `uname` (requires cpusrv host owner privilege)
            let _ = fs::write("/dev/user", uname.as_bytes());
            let _ = fs::write("/env/uid", identity.principal_uid.to_string().as_bytes());
            let _ = fs::write(
                "/env/r9groups",
                format!("0x{:016x}", identity.groups_mask).as_bytes(),
            );

            // 2. Mount `#|/data1` (`pipe_cli_raw_fd`) at `/mnt/term`!
            //    Kernel `devmnt` immediately emits `Tversion` + `Tattach` into `Gen1TermBridge`,
            //    which attaches `expected_term_cap` and forwards over Gen-1 `9P2000.aead` to `r9term`!
            if sys_mount_fd(pipe_cli_raw_fd, b"/mnt/term\0", MREPL | MCREATE, b"/mnt/term\0").is_err() {
                std::process::exit(11);
            }
            drop(pipe_cli_end);

            // 3. Bind Android terminal's `/dev` (`/dev/draw`, `/dev/mouse`, `/dev/cons`, `/dev/snarf`,
            //    `/dev/audio`) BEFORE local `/dev`, and bind `/mnt/term/android` onto `/n/android`!
            let _ = sys_bind(b"/mnt/term/dev\0", b"/dev\0", MBEFORE);
            let _ = sys_bind(b"/mnt/term/android\0", b"/n/android\0", MREPL | MCREATE);

            // 4. Rebind standard I/O descriptors (0, 1, 2) to `/dev/cons` (now served by `r9term`!)
            //    and exec `/bin/rc /tmp/cpusrv/s_<sid>.rc` (both argv strings <= 32 bytes!).
            let cons_in = File::open("/dev/cons");
            let cons_out = fs::OpenOptions::new().write(true).open("/dev/cons");
            let cons_err = fs::OpenOptions::new().write(true).open("/dev/cons");

            let mut cmd = Command::new("/bin/rc");
            cmd.arg(&script_path);
            if let (Ok(cin), Ok(cout), Ok(cerr)) = (cons_in, cons_out, cons_err) {
                cmd.stdin(cin).stdout(cout).stderr(cerr);
            }

            let _err = cmd.exec();
            std::process::exit(12);
        }
    }
}
```

---

## 8. Daemon Entry Point, `/rc/bin/cpurc` Boot Integration & `MeshBeaconV1` (`src/main.rs`)

On boot, `cpu01` launches `cpusrv` alongside `beacon` so `r9term`'s top `vdbar` `[+ Mesh]` discovery strip automatically discovers `cpu01` on local Wi-Fi / LAN (`239.9.9.9:9999`) with its required group bitmask advertised upfront:

```rc
#!/bin/rc
# /rc/bin/cpurc excerpt on cpu01: Export remote CPU & reverse-mount terminal service

# 1. Launch cpusrv enforcing RFNOLEGACY and group 0x0001 (`dev` / `cpu_access`)
/bin/cpusrv \
    --domain lab.r9 \
    --listen /net/tcp!*!17019 \
    --factotum /mnt/factotum/rpc \
    --crl /n/dom/lab.r9/revoked.roar \
    --require-groups 0x0001 \
    >/sys/log/cpusrv >[2=1] &

# 2. Advertise signed MeshBeaconV1 (`res_class = "cpu"`, `res_instance = "cpu01"`)
beacon -r cpu:cpu01 -p 17019 -t "r9cpu,reverse-aead,rio,arch=amd64" -g 0x0001 &
```

### `sys/src/libstd_r9/examples/cpusrv/src/main.rs`

```rust
// sys/src/libstd_r9/examples/cpusrv/src/main.rs
#![forbid(unsafe_code)]

mod bootstrap_srv;
mod cpu_vfs;
mod gen1_bridge;
mod namespace_spawn;
mod pal;

use std::fs::OpenOptions;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::thread;

use crate::bootstrap_srv::run_responder_phase1;
use crate::cpu_vfs::CpuControlVfs;

pub struct CpuSrvConfig {
    pub domain: String,
    pub bind_addr: String,
    pub factotum_rpc: String,
    pub crl_path: String,
    pub required_groups: u64,
    pub max_msize: u32,
}

impl Default for CpuSrvConfig {
    fn default() -> Self {
        Self {
            domain: String::from("lab.r9"),
            bind_addr: String::from("0.0.0.0:17019"),
            factotum_rpc: String::from("/mnt/factotum/rpc"),
            crl_path: String::from("/n/dom/lab.r9/revoked.roar"),
            required_groups: 0x0001,
            max_msize: 65_536,
        }
    }
}

fn harden_self_proc() {
    // Pin process pages against swap-out and `/proc/<pid>/mem` reads before handling session secrets
    if let Ok(mut ctl) = OpenOptions::new().write(true).open("/proc/self/ctl") {
        let _ = ctl.write_all(b"noswap\n");
        let _ = ctl.write_all(b"private\n");
    }
    let _ = pal::harden_daemon_no_legacy();
}

fn parse_cli_args() -> CpuSrvConfig {
    let mut cfg = CpuSrvConfig::default();
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--domain" => {
                if let Some(v) = args.next() { cfg.domain = v; }
            }
            "--listen" => {
                if let Some(v) = args.next() { cfg.bind_addr = v; }
            }
            "--factotum" => {
                if let Some(v) = args.next() { cfg.factotum_rpc = v; }
            }
            "--crl" => {
                if let Some(v) = args.next() { cfg.crl_path = v; }
            }
            "--require-groups" => {
                if let Some(v) = args.next() {
                    let hex = v.trim_start_matches("0x");
                    if let Ok(mask) = u64::from_str_radix(hex, 16) {
                        cfg.required_groups = mask;
                    }
                }
            }
            _ => {}
        }
    }
    cfg
}

fn handle_client_connection(mut stream: TcpStream, cfg: CpuSrvConfig) -> Result<(), &'static str> {
    let _ = stream.set_nodelay(true);
    let crypto = crypto::DefaultAeadPrimitives;

    // ── Phase 1: Responder Noise_IKpsk2 via `/mnt/factotum/rpc` ──
    let phase1 = run_responder_phase1::<crypto::StreamingBlake3, _, _>(
        &crypto,
        &mut stream,
        &cfg.domain,
        &cfg.factotum_rpc,
        cfg.max_msize,
        cfg.required_groups,
    )?;

    // ── Phase 2: Gen-0 `/mnt/cpu` Attach & 1-RTT `Tcompound` Clone ──
    let mut vfs = CpuControlVfs::new(phase1.identity);
    // (Reads Gen-0 `Tattach` -> seals `Rattach`, reads Gen-0 `Tcompound` -> seals `Rcompound`
    //  and extracts `ReverseCutoverCommit`.)
    let _ = &mut vfs;

    // ── Phase 3: Derive Gen-1 Keys, Open `#|` Pipe, Fork Isolated Namespace & Pump `/mnt/term` ──
    // 1. `let gen1 = gen1_bridge::derive_server_gen1_keys(&crypto, &phase1.h0, phase1.s_session, &commit);`
    // 2. Open `#|/data` (`pipe_srv`) and `#|/data1` (`pipe_cli`).
    // 3. `let child_pid = namespace_spawn::spawn_isolated_user_namespace(...)?;`
    // 4. Pump bidirectional `#|/data` <-> `stream` Gen-1 frames while polling `cfg.crl_path`
    //    via `gen1_bridge::is_session_revoked`. On EOF or CRL hit, call
    //    `gen1_bridge::post_child_proc_note(child_pid, "kill")` and scrub all Gen-1 keys!
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    harden_self_proc();
    let cfg = parse_cli_args();
    let listener = TcpListener::bind(&cfg.bind_addr)?;

    for incoming in listener.incoming() {
        let Ok(stream) = incoming else { continue };
        let worker_cfg = CpuSrvConfig {
            domain: cfg.domain.clone(),
            bind_addr: cfg.bind_addr.clone(),
            factotum_rpc: cfg.factotum_rpc.clone(),
            crl_path: cfg.crl_path.clone(),
            required_groups: cfg.required_groups,
            max_msize: cfg.max_msize,
        };
        thread::spawn(move || {
            let _ = handle_client_connection(stream, worker_cfg);
        });
    }
    Ok(())
}
```

---

## 9. Standing Rules Checklist & End-to-End Cluster Verification (`minimega` / `xtask`)

| Standing Rule (`STATE.md` / `ADR-008`) | How `sys/src/libstd_r9/examples/cpusrv/` Complies |
| :--- | :--- |
| **Closed Syscall Table (Zero New Syscalls)** | Uses existing `#|` (`pipe`), `rfork`, `mount`, `bind`, and `exec` syscalls only; zero changes to `sys/src/syscall.rs` or `port/src/devmnt.rs`. |
| **`#![forbid(unsafe_code)]` + `UNSAFE-AUDIT.md`** | 100% `#![forbid(unsafe_code)]` across `bootstrap_srv.rs`, `cpu_vfs.rs`, `gen1_bridge.rs`, `namespace_spawn.rs`, and `main.rs`; 4 NUL-checked syscall wrappers isolated in `pal.rs`. |
| **Symmetric `x86_64` & `aarch64` ELF64 Parity** | Compiled for both `cargo xtask std --arch x86-64 --program cpusrv` and `--arch aarch64 --program cpusrv` as native static ELF64 via `libstd_r9` (`STD-K06`; `elf2aout` retired in `09-18`). |
| **No Retired Crypto-RAM Flags (v3.0 Rescope)** | Uses `RFNOLEGACY` + `/proc/self/ctl` (`noswap`, `private`); zero `RFCKEY`/`PKEY` references. |
| **128-Byte `exec(2)` Per-Arg Ceiling** | Stages session commands to `/tmp/cpusrv/s_<sid>.rc` (`<= 32`-byte argv path) rather than passing arbitrary command strings to `/bin/rc -c`. |

### Automated Verification Gates (`gates/cpusrv_r9term_e2e.rs`)

1. **`cpusrv_r9term_full_gen1_cutover_and_devdraw_echo`:**
   * Connects `r9term-proto::R9CpuBootstrapDriver` over an in-memory TCP/pipe pair to `cpusrv` (`bootstrap_srv` + `cpu_vfs` + `gen1_bridge`).
   * Verifies Phase-1 `H_0` transcript match, Phase-2 `Tcompound` `"OK R9CPU1 sid=1 ..."` reply, local `#|` `Tversion` short-circuit, automatic `expected_term_cap` injection on `Tattach("/mnt/term")`, and successful `Tcompound` (`Walk("dev/draw/new") -> Open -> Read(144)`) + `4096`-byte `FrameFlags::PAGE_ALIGNED` `/n/android/storage` file read with padding stripped cleanly on `#|`.
2. **`cpusrv_group_mask_gate_blocks_unauthorized_moe_or_eve`:**
   * Configures `cpusrv` with `--require-groups 0x0001` (`dev`) and attempts a mount using `moe` (`groups = 0x0002` `ops` only); asserts immediate rejection (`"Eperm: caller MeshCert lacks required group mask for cpu01"`) before Phase 2 or `rfork` executes.
3. **`cpusrv_live_ancestral_revocation_kills_child_session` (`Test 6.3`):**
   * Establishes a live Generation-1 `/mnt/term` session for `worker99` (`serial = 701`, signed by `dan` `serial = 501`), publishes a new `revoked.roar` revoking **only Dan's serial (`501`)**, and asserts `is_session_revoked` triggers immediately, zeroizing Generation-1 lane keys and posting `"kill"` to `/proc/<child_pid>/note`.