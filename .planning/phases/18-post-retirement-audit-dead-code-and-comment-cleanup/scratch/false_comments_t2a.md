# Wave 4 False / Stale Comments — `W2-T2A` (`port` VFS, Chan/FID, Security Devices & Lifecycle)

The following glaringly false or stale comments were found during the `W2-T2A` Stage 2 audit (recorded without broad comment edits per Stage 2 rules):

1. **`port/src/chan/tlv.rs:41` & `:86`**
   - **Comment**: Claims `EXT_STATELESS_CAP` payload is `24` bytes (`| 5 | EXT_STATELESS_CAP | 24 | ... |`, and `/// An EXT_STATELESS_CAP payload: 24 bytes, unparsed here...`).
   - **Code reality**: `STATELESS_CAP_LEN` is `36` (`pub const STATELESS_CAP_LEN: usize = 36;` at line 55, carrying `StatelessCap`'s 20-byte authority header + 16-byte `mac_tag`).

2. **`port/src/chan.rs:24-32`**
   - **Comment**: Claims `tlv`, `msg`, `transport`, and `fid.rs` are doc-only / not implemented yet (`The rest of the namespace (tlv, msg, transport, and port/src/fid.rs) is named in doc comments only so later plans do not re-decide module boundaries...`).
   - **Code reality**: Lines 35-38 immediately declare `pub mod msg; pub mod sched; pub mod tlv; pub mod transport;` and `port/src/fid.rs` is fully implemented.

3. **`port/src/fid.rs:84` & `:104-109`**
   - **Comment**: Line 84 says `a forged capability passes the tag check with probability 2^-64` (8-byte tag), and lines 104-109 say `There is no authentication in r9 yet, so client_id is a nonzero u32 token...`.
   - **Code reality**: `StatelessCap.mac_tag` was upgraded to `[u8; 16]` (128-bit BLAKE3 keyed MAC, `2^-128` forgery probability, lines 56-62 & 220), and `r9` has full Noise IK + `devcap` + `R9RBAC01` authentication.

4. **`port/src/devcap.rs:356-358`**
   - **Comment**: Says `Not wired into a syscall yet (r9 has no REMOVE syscall...`.
   - **Code reality**: `REMOVE(25)` (`sys_remove`) is implemented on both `x86_64` and `aarch64` and dispatches through `namec::remove_chan` directly to `devcap::remove`.

5. **`port/src/devsrv.rs:16-19`**
   - **Comment**: Module header claims `No permissions/ownership (r9 is single-user this era); no removal... and the donor's CCEXEC/CRCLOSE/QTAUTH guards have no r9 counterpart`.
   - **Code reality**: Directly contradicted by `devsrv.rs` itself: `SrvEntry` stores `owner` and `perm` (lines 48-50), `perm_allows` and `removal_allowed` enforce user/eve checks (lines 106-145), `write` enforces `cexec`, `rclose`, and `QTAUTH` guards (lines 284-301), and `remove` implements service removal (lines 311-348).

6. **`port/src/devenv.rs:355-357`**
   - **Comment**: Claims `No permission check — r9 has no per-proc user or eve privilege split`.
   - **Code reality**: `devcons::current_user()`, `devcons::iseve()`, `devcap`, and `devsrv` all implement per-proc user and `eve`/`hostowner` privilege checks.

7. **`port/src/devcons.rs:98-100`, `:954`, & `:1104-1105`**
   - **Comment**:
     - Lines 98-100 claim `#c/swap` refuses fd writes because `r9 has no storage driver yet` (`devsd` VirtIO-blk + NVMe storage drivers exist).
     - Line 954 says `Under the root the four files resolve by name` when `FILES` has 14 entries (`cons`, `null`, `zero`, `pid`, `user`, `hostowner`, `osversion`, `sysname`, `random`, `drivers`, `kmesg`, `swap`, `sysstat`, `bintime`, `time`).
     - Lines 1104-1105 say `user is read-only — user mutation rides devcap::write` immediately above `QID_USER => { set_current_user(...)?; }` which handles writes to `#c/user` directly.

8. **`port/src/pgrp.rs:79-80`**
   - **Comment**: `/// The per-process namespace group (the donor's Pgrp mount half — the env half arrives with devenv in a later plan).`
   - **Code reality**: `devenv` (`EnvGroup`) is already implemented in `port/src/devenv.rs` and wired into `rfork` (`RFENVG`/`RFCENVG`).

9. **`port/src/chan/transport.rs:18-19` & `:49-50`**
   - **Comment**: Claims `No socket, VirtIO queue, or kernel Chan is touched here; there is no live connection in r9 yet` and `there is no wall clock on this path yet; the caller passes now_ms`.
   - **Code reality**: Live sessions run over `devmnt`, `exportfs`, and `mesh` (`VirtIO` / L2 / TCP) driven by `devmnt::poll_sessions` with hardware monotonic clocks.
