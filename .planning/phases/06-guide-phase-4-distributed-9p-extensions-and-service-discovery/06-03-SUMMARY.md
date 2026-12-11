# Plan 06-03 — Multi-lane `9P2000.aead` wire, two-stage MAC and 36-byte `StatelessCap` (`DIST-13`): summary

**Status (2026-12-10).**  Executed on the owner's `aarch64-darwin` host,
from `main` at `86f56bb4` with the Phase 6 handoff records.  The Phase 5
single-lane envelope is upgraded in place to the December 2026 RFC: the
three §15.C pins, the 36-byte capability, the sentinels and the advisory
zone are green on both crypto backends and in the aarch64 SMP stress
gate.  No `unsafe` was added; `crypto/`, `port/src/chan*`,
`port/src/fid.rs` and `crypto/src/lane.rs` remain inside their forbids.

## Commits

1. **`4019c94f`** — *docs(phase-06): plan 06-03's RED pin — the two-stage envelope, lanes and 36-byte cap are absent from the Phase 5 wire*
   `06-03-RED.log`: the new pins fail on `86f56bb4` (60-byte empty
   frame, advisory zone refused, no `authority_id`, no `crypto::lane`,
   no stage-1 entry point, no 64-packet window, no tag helpers).
2. **`ec3adf8a`** — *feat(crypto): the per-lane key hierarchy and 64-packet replay window*
   `crypto/src/lane.rs` (new), `crypto/src/lib.rs`,
   `crypto/src/session.rs`, `crypto/tests/session.rs`.  The old
   `session::derive` stays as the tracer's 18-byte derivation; the
   session handshake uses `lane::derive_lanes`.
3. **`9ea530c4`** — *feat(chan,fid): the two-stage envelope, advisory TLVs and the 36-byte StatelessCap*
   `port/src/chan.rs`, `chan/wire.rs`, `chan/tlv.rs`, `port/src/fid.rs`,
   and the `aead_wire`/`aead_tlv`/`aead_fid` pins.
4. **`b0fb28e3`** — *feat(chan): the three-lane session — per-lane keys, datagram windows and stage-1 header verification*
   `port/src/chan/transport.rs`, `port/tests/common/aead_link.rs`,
   `port/tests/aead_transport.rs`.

## The wire, exactly (RFC §3.3, §4.1–4.5, §5.2)

```
[0..28]                  AeadHeader
  Size[4] Type[1] Tag[2] FrameFlags[1] FidHandle[8] SeqNonce[8]
  ExtMask[2] ExtTLVsLength[2]
[28 .. 28+ext_len]       ExtTLVs (8-byte aligned records)
[28+ext_len .. +16]      Header MAC: keyed BLAKE3("r9 hdr mac", header||TLVs)[0..16]
[ct_start .. ct_end]     Ciphertext (if HAS_PAYLOAD)
[ct_end .. ct_end+32]    Payload MAC: keyed BLAKE3("r9 pkt mac", packet[0..ct_end])[0..32]
```

- `Size = 28 + ext_len + 16 + body_len + (body_len > 0 ? 32 : 0)`; the
  structural minimum is **44** and the bound is
  `min(negotiated_msize, 16 MiB)`.
- Byte 7 is `FrameFlags`: `PAGE_ALIGNED=0x01`, `HAS_PAYLOAD=0x02`,
  `SOFT_MOUNT=0x04`, `REKEY_EXCHANGE=0x08`; unknown bits and
  `PAGE_ALIGNED` without `HAS_PAYLOAD` are refused.
- Tags: client `0x0001..=0x7FFF`, server callbacks
  `0x8000..=0xFFFE`, `NOTAG=0xFFFF` only for version, the six exchange
  messages, `Trekey`/`Rrekey`, `Tstream`/`Rstream` and
  `Tcompound`/`Rcompound`; tag 0 is invalid.
- Sentinels (`port::chan`): `AFID_REKEY = 0xFFFF_FFFD`,
  `FID_CURRENT = 0xFFFF_FFFE`, `NOFID = 0xFFFF_FFFF`; the in-band
  exchange's `Tauth`, `Twrite` and `Tread` now name `0xFFFF_FFFD`.
- ExtMask: mandatory zone `0x00FF` (known `0x003F`) fails closed on an
  unknown bit; advisory zone `0xFF00` skips an unknown record after the
  ascending-order, reserved-zero, 8-byte-aligned and zero-pad checks.
  `EXT_DEADLINE` is a relative nanosecond budget; zero is expired and
  `tlv::deduct_deadline` subtracts a hop's residence.
- `MeshRouteHeader` is the 40-byte `dst_node[16] src_node[16]
  payload_len_le[4] path_epoch_le[2] lane[1] hop_limit[1]` codec; it is
  built and pinned here and is threaded into the socket paths by
  `06-06`/`06-08`, not by this plan.

## Per-lane key schedule (`crypto/src/lane.rs`)

The 19-byte HKDF-Expand `info` is the RFC's literal (the plan's
"r9 aead key" sketch was a typo; the RFC and `docs/factotum-mesh-bringup.md`
§3 both say `"9P2000.aead" || 0x00`):

```
info[0..11]  = "9P2000.aead"
info[11]     = 0x00
info[12]     = direction (0x01 C->S, 0x02 S->C)
info[13]     = purpose   (0x01 cipher, 0x02 MAC, 0x03 nonce prefix)
info[14]     = lane      (0 Control, 1 Metadata, 2 BulkPage)
info[15..19] = generation_le (u32)
```

`derive_lanes(secret, transcript, generation)` runs one HKDF-Extract
(transcript is the salt, the session secret the IKM) and derives all
six lane sets.  A lane's nonce is `nonce_prefix[4] || seq_nonce_le[8]`;
page `i` of a `PAGE_ALIGNED` body uses ChaCha20 block `1 + 64*i`, the
parameter block counter 0.  The key bytes stay inside `crypto/`:
`LaneKeys` wraps `DirectionKeys` and exposes only MAC/keystream
operations (`as_direction`/`from_direction` exist for the tracer and
return a borrow, never bytes).

`ReplayWindow` is the 64-packet bitmap: `check` is read-only and runs
before the Payload MAC, `commit` only after both stages verify.
Control is `ReliableOrdered`; Metadata and BulkPage use the window when
`TransportConfig::datagram_mesh` is set.

## The 36-byte capability (RFC §5.2)

```
qid_path_le[8] qid_vers_le[4] qid_type[1] mode[1] epoch_le[2]
authority_id_le[4] mac_tag[16]
```

`mac_tag = Keyed_BLAKE3(volume_secret, "r9 stateless cap", bytes[0..20])[0..16]`.
The table issues `authority_id = 0` until a storage volume names one
(`06-10`/Phase 13); the tag covers the scope, so a changed
`authority_id` is refused.  The `EXT_STATELESS_CAP` record is
4-byte header + 36-byte value = 40 bytes.

## Verification

| Check | Result |
|---|---|
| `cargo xtask test-9p` | **14 legs (7 default + 7 scalar-backend twins), 316 test executions, 0 failed — twice consecutively** |
| `cargo xtask test` | **1,894 passed, 0 failed, 4 ignored — twice consecutively** |
| `cargo xtask check` | rc=0 — twice |
| `cargo xtask clippy` | rc=0 — twice |
| `boot-r9-smp-stress` (aarch64, `aeadloop=1`) | **ALL STAGES PASS — twice** (boot, `#M` enumeration, 8×4096 read, concurrent read/clunk + exec-churn across 2 CPUs, `SMP_STRESS_OK`, no deadlock/panic/rank fault) |
| x86_64 kernel build (`--arch x86-64 --config q35shell`) | rc=0 |
| `cargo xtask clippy --arch x86-64 --config q35shell` | rc=0 |
| `cargo xtask clippy --arch aarch64 --config virtshell` | rc=0 |
| Quick gate (`cargo xtask gate --accel tcg`) | **not run**: `GATE-VENUE not-linux` — the q35 quick gate is a Linux-host task (D-13); the kernel builds and the host suite stand for it on this Mac |

Per-file counts in `test-9p` (each on the default and soft backend):
`crypto --lib session` 9, `crypto --test session` 11, `aead_wire` 20,
`aead_tlv` 13, `aead_transport` 59, `aead_fid` 35, `aead_negotiate` 11.
Captures: `target/red06/final-06-03-*.log`.

## Deviations and notes

- `check_header` now rejects tag 0 and `NOTAG` outside version/re-key
  space.  Existing pins that used tags `0..3` for ordinary traffic were
  moved to `1..4`; that is the RFC's rule, not a weakened test.
- `LaneKeys::from_direction` and `as_direction` are public so the
  tracer's thin `seal_packet`/`open_packet` and the independent test
  derivations can hold a lane.  They expose operations, not key bytes.
- The hand-written exchange frames in `aead_transport` now name
  `AFID_REKEY = 0xFFFF_FFFD`; the transcript pin proves the transport
  absorbs the same unpadded frames the test writes by hand.
- `MeshRouteHeader` is a codec only in this plan; the in-band exchange
  still rides the Control lane directly, and the 40-byte shim is
  attached by the mesh/exportfs work (`06-06`, `06-08`).
- The `crypto::session` 18-byte derivation remains for the Phase 4
  tracer and its pins; production `Session` uses the lane schedule.

## Requirements

`DIST-13` ticked in `.planning/REQUIREMENTS.md`: multi-lane framing,
the two-stage Header/Payload MAC, 36-byte volume-scoped
`StatelessCap`, `AFID_REKEY`/`FID_CURRENT`/`NOFID`, callback tags,
mandatory/advisory `ExtMask` and the relative `EXT_DEADLINE` are built
and pinned.  The remaining Appendix A.2 names belong to later plans
(`noise_ik`/`MeshCert` 06-04–06-05, the live mount 06-06).

**Next:** plan `06-04` — `crypto/src/{noise_ik,cert}.rs`: X25519 +
Ed25519, `Noise_IKpsk2`, 152-byte `MeshCert`, 144-byte
`SignedCrlHeader` + `revoked.roar`, 48-byte `CapGrant`.
