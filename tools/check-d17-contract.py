#!/usr/bin/env python3
"""Validate the frozen D-17..D-31 contract vectors and document anchors."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "docs" / "protocols" / "fixtures" / "d17-d31-contract-v1.json"
DOMSTATE = ROOT / "docs" / "mesh" / "domstate.md"
PLAN = (
    ROOT
    / ".planning"
    / "phases"
    / "06-guide-phase-4-distributed-9p-extensions-and-service-discovery"
    / "06-16-PLAN.md"
)
D17_PLAN = PLAN.with_name("06-D17-D27-PLAN.md")

MAX_SIGNED_INPUT = 4096
MAX_LOG_PAYLOAD = 4 * 1024 * 1024
MAX_STATE_PAYLOAD = 16 * 1024 * 1024
MAX_LIVE_STATE = 64 * 1024 * 1024
MAX_SESSION_FID_STATE = 256 * 1024
MAX_SESSION_STREAM_STATE = 64 * 1024
MAX_SESSION_REFS = 4096
MAX_SESSION_REFS_BYTES = 64 * 1024 * 1024
MAX_OPR_CANONICAL_OP = 1024 * 1024
MAX_REPLY_BYTES = 16 * 1024 * 1024
MAX_REPLY_CHUNKS = 256
MAX_REPLY_CHUNK = 64 * 1024
MAX_FENCE_DETAIL = 1024
MAX_SERVICE_REPLIES = 65536
MAX_SERVICE_REPLY_BYTES = 64 * 1024 * 1024

MAGICS = {
    "membership": "R9DSMBR\\0",
    "hard_state": "R9DSHARD\\0",
    "log": "R9DSLOG\\0",
    "snapshot": "R9DSSNP\\0",
    "lease": "R9DSLES\\0",
    "session": "R9DSSES\\0",
    "operation": "R9DSOPR\\0",
    "migration": "R9DSMIG\\0",
}

EXPECTED_CONSTANTS = {
    "detached_ttl_ms": 300000,
    "lease_ttl_ms": 30000,
    "lease_renew_after_ms": 10000,
    "departed_incarnation_quarantine_ms": 90000,
    "snapshot_checkpoint_interval_ms": 5000,
    "max_clock_skew_ms": 2000,
    "raft_heartbeat_ms": 50,
    "raft_election_timeout_min_ms": 300,
    "raft_election_timeout_max_ms": 600,
    "raft_voters": 3,
    "raft_quorum": 2,
    "compaction_entries": 1024,
    "compaction_payload_bytes": 1048576,
    "backup_batch_records": 64,
    "backup_batch_bytes": 262144,
    "backup_batch_interval_ms": 50,
    "membership_signed_input_max_bytes": 4096,
    "operation_journal_max_records": 4096,
    "operation_journal_max_reply_bytes": 67108864,
    "operation_journal_max_single_reply_bytes": 16777216,
    "service_reply_retain_records": 65536,
    "service_reply_retain_bytes": 67108864,
    "anonymous_children": 32,
    "anonymous_child_min": 0,
    "anonymous_child_max": 31,
    "detached_sessions_per_listener": 32,
    "max_server_pace_ns": 1000000000,
    "migration_ticket_ttl_ms": 30000,
}


class ContractError(ValueError):
    pass


def require(condition: bool, message: str) -> None:
    if not condition:
        raise ContractError(message)


# --- compact pure-Python BLAKE3 (32-byte digest) ---

_IV = (
    0x6A09E667,
    0xBB67AE85,
    0x3C6EF372,
    0xA54FF53A,
    0x510E527F,
    0x9B05688C,
    0x1F83D9AB,
    0x5BE0CD19,
)
_PERM = (2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8)
_MASK32 = 0xFFFFFFFF
_CHUNK_START = 1
_CHUNK_END = 2
_PARENT = 4
_ROOT = 8


def _rotr(x: int, n: int) -> int:
    return ((x >> n) | (x << (32 - n))) & _MASK32


def _g(s: list[int], a: int, b: int, c: int, d: int, mx: int, my: int) -> None:
    s[a] = (s[a] + s[b] + mx) & _MASK32
    s[d] = _rotr(s[d] ^ s[a], 16)
    s[c] = (s[c] + s[d]) & _MASK32
    s[b] = _rotr(s[b] ^ s[c], 12)
    s[a] = (s[a] + s[b] + my) & _MASK32
    s[d] = _rotr(s[d] ^ s[a], 8)
    s[c] = (s[c] + s[d]) & _MASK32
    s[b] = _rotr(s[b] ^ s[c], 7)


def _compress(
    cv: list[int] | tuple[int, ...],
    block_words: list[int],
    counter: int,
    block_len: int,
    flags: int,
) -> list[int]:
    s = list(cv) + list(_IV[:4]) + [
        counter & _MASK32,
        (counter >> 32) & _MASK32,
        block_len,
        flags,
    ]
    m = list(block_words)
    for r in range(7):
        _g(s, 0, 4, 8, 12, m[0], m[1])
        _g(s, 1, 5, 9, 13, m[2], m[3])
        _g(s, 2, 6, 10, 14, m[4], m[5])
        _g(s, 3, 7, 11, 15, m[6], m[7])
        _g(s, 0, 5, 10, 15, m[8], m[9])
        _g(s, 1, 6, 11, 12, m[10], m[11])
        _g(s, 2, 7, 8, 13, m[12], m[13])
        _g(s, 3, 4, 9, 14, m[14], m[15])
        if r != 6:
            m = [m[i] for i in _PERM]
    out = [0] * 16
    for i in range(8):
        out[i] = s[i] ^ s[i + 8]
        out[i + 8] = s[i + 8] ^ cv[i]
    return out


def _block_words(block: bytes) -> list[int]:
    padded = block + b"\x00" * (64 - len(block))
    return [int.from_bytes(padded[i * 4 : i * 4 + 4], "little") for i in range(16)]


def _chunk_output(data: bytes, chunk_index: int) -> tuple[list[int], list[int], int, int, int]:
    cv = list(_IV)
    blocks = max(1, (len(data) + 63) // 64)
    for bi in range(blocks):
        block = data[bi * 64 : (bi + 1) * 64]
        words = _block_words(block)
        flags = 0
        if bi == 0:
            flags |= _CHUNK_START
        if bi == blocks - 1:
            flags |= _CHUNK_END
            return cv, words, chunk_index, len(block), flags
        cv = _compress(cv, words, chunk_index, len(block), flags)[:8]
    raise AssertionError("unreachable")


def _chunk_cv(data: bytes, chunk_index: int) -> list[int]:
    cv, words, counter, block_len, flags = _chunk_output(data, chunk_index)
    return _compress(cv, words, counter, block_len, flags)[:8]


def _tree_output(data: bytes) -> tuple[list[int], list[int], int, int, int]:
    if len(data) <= 1024:
        return _chunk_output(data, 0)
    chunks = [data[i : i + 1024] for i in range(0, len(data), 1024)]

    def subtree_cv(lo: int, hi: int) -> list[int]:
        if hi - lo == 1:
            return _chunk_cv(chunks[lo], lo)
        n = hi - lo
        p = 1
        while p * 2 < n:
            p *= 2
        left = subtree_cv(lo, lo + p)
        right = subtree_cv(lo + p, hi)
        return _compress(list(_IV), left + right, 0, 64, _PARENT)[:8]

    n = len(chunks)
    p = 1
    while p * 2 < n:
        p *= 2
    left = subtree_cv(0, p)
    right = subtree_cv(p, n)
    return list(_IV), left + right, 0, 64, _PARENT


def blake3(data: bytes) -> bytes:
    cv, words, counter, block_len, flags = _tree_output(data)
    out = _compress(cv, words, counter, block_len, flags | _ROOT)
    return b"".join(w.to_bytes(4, "little") for w in out[:8])


def blake3_hex(data: bytes) -> str:
    return blake3(data).hex()


def _decode_hex(name: str, value: str, length: int | None = None) -> bytes:
    require(isinstance(value, str), f"{name}: not a hex string")
    require(
        len(value) % 2 == 0 and re.fullmatch(r"[0-9a-f]*", value) is not None,
        f"{name}: not canonical lowercase hex",
    )
    raw = bytes.fromhex(value)
    if length is not None:
        require(len(raw) == length, f"{name}: expected {length} bytes, got {len(raw)}")
    return raw


def _u16(raw: bytes, off: int) -> int:
    return int.from_bytes(raw[off : off + 2], "little")


def _u32(raw: bytes, off: int) -> int:
    return int.from_bytes(raw[off : off + 4], "little")


def _u64(raw: bytes, off: int) -> int:
    return int.from_bytes(raw[off : off + 8], "little")


def _nonzero(raw: bytes, name: str) -> None:
    require(any(raw), f"{name}: must be nonzero")


def _zero(raw: bytes, name: str) -> None:
    require(not any(raw), f"{name}: must be zero")


def _check_nul_label(label: str) -> bytes:
    require(label.endswith("\\0"), f"label must end with literal NUL escape: {label!r}")
    return label[:-2].encode("latin-1") + b"\x00"


def _label_bytes(label: str) -> bytes:
    return _check_nul_label(label)


def _parse_record_fields(hex_value: str, name: str) -> bytes:
    raw = _decode_hex(name, hex_value)
    require(len(raw) >= 8, f"{name}: truncated")
    return raw


# --- operation id TLV ---


def evaluate_operation_id_tlv(
    tlv_hex: str | None,
    *,
    frame_kind: str = "request",
    mutating: bool = True,
    feature_negotiated: bool = True,
) -> str | None:
    if tlv_hex is None:
        if frame_kind == "reply":
            return None
        if frame_kind != "request":
            return "operation id invalid"
        if mutating and not feature_negotiated:
            return "operation id unsupported"
        if mutating:
            return "operation id required"
        return None
    raw = _decode_hex("operation id tlv", tlv_hex)
    if frame_kind == "reply":
        return "operation id invalid"
    if not mutating:
        return "operation id invalid"
    if not feature_negotiated:
        return "operation id unsupported"
    if len(raw) != 24:
        return "operation id invalid"
    if raw[0] != 11:
        return "operation id invalid"
    if raw[1] != 0:
        return "operation id invalid"
    if _u16(raw, 2) != 16:
        return "operation id invalid"
    value = raw[4:20]
    if not any(value):
        return "operation id required"
    if any(raw[20:24]):
        return "operation id invalid"
    return None


# --- record validators ---


def validate_membership_record(
    record_hex: str,
    expected: dict | None = None,
    public_key_hex: str | None = None,
) -> dict:
    raw = _parse_record_fields(record_hex, "R9DSMBR")
    require(len(raw) == 276, f"R9DSMBR: expected 276 bytes, got {len(raw)}")
    require(raw[0:8] == b"R9DSMBR\x00", "R9DSMBR: bad magic")
    kid = _u16(raw, 8)
    require(kid != 0, "R9DSMBR: signer_kid must be nonzero")
    _zero(raw[10:12], "R9DSMBR: reserved[2]")
    seq = _u64(raw, 12)
    require(seq != 0, "R9DSMBR: membership_seq must be nonzero")
    domain = raw[20:36]
    cluster = raw[36:52]
    issuer = raw[52:68]
    for name, value in (("domain", domain), ("cluster_id", cluster), ("issuer_id", issuer)):
        _nonzero(value, f"R9DSMBR: {name}")
    count = _u16(raw, 68)
    require(count == 3, f"R9DSMBR: voter_count must be 3, got {count}")
    _zero(raw[70:72], "R9DSMBR: reserved2[2]")
    voters = [raw[72 + i * 16 : 88 + i * 16] for i in range(3)]
    for i, voter in enumerate(voters):
        _nonzero(voter, f"R9DSMBR: voter[{i}]")
    require(voters[0] < voters[1] < voters[2], "R9DSMBR: voters must be sorted and unique")
    endpoints = []
    for i in range(3):
        off = 120 + i * 20
        ep = raw[off : off + 20]
        family = ep[0]
        require(family in (4, 6), f"R9DSMBR: endpoint[{i}] bad addr_family {family}")
        require(ep[1] == 0, f"R9DSMBR: endpoint[{i}] reserved byte nonzero")
        port = _u16(ep, 2)
        require(port != 0, f"R9DSMBR: endpoint[{i}] port must be nonzero")
        addr = ep[4:20]
        if family == 4:
            require(addr[0:10] == b"\x00" * 10 and addr[10:12] == b"\xff\xff", f"R9DSMBR: endpoint[{i}] not IPv4-mapped IPv6")
            require(any(addr[12:16]), f"R9DSMBR: endpoint[{i}] address zero")
        else:
            require(any(addr), f"R9DSMBR: endpoint[{i}] address zero")
        endpoints.append({"addr_family": family, "port": port, "net_addr": addr.hex()})
    tbs = raw[0:180]
    require(len(b"r9 domstate membership\x00") + len(tbs) <= MAX_SIGNED_INPUT, "R9DSMBR: signed input exceeds 4096-byte bound")
    config_digest = raw[180:212]
    expected_digest = blake3(b"r9 domstate config\x00" + tbs)
    require(config_digest == expected_digest, "R9DSMBR: config_digest mismatch")
    signature = raw[212:276]
    _nonzero(signature, "R9DSMBR: signature")
    if public_key_hex is not None:
        try:
            status = verify_membership_signature(
                {"signature": signature, "tbs": tbs}, public_key_hex
            )
        except Exception as exc:
            raise ContractError(f"R9DSMBR: signature verification failed: {exc}") from exc
        require(status in ("verified", "skipped-no-cryptography"), "R9DSMBR: signature verification unsupported")
    if expected:
        if "domain_hex" in expected:
            require(domain.hex() == expected["domain_hex"], "R9DSMBR: domain mismatch")
        if "cluster_id_hex" in expected:
            require(cluster.hex() == expected["cluster_id_hex"], "R9DSMBR: cluster_id mismatch")
        if "issuer_id_hex" in expected:
            require(issuer.hex() == expected["issuer_id_hex"], "R9DSMBR: issuer_id mismatch")
        if "signer_kid" in expected:
            require(kid == expected["signer_kid"], "R9DSMBR: signer_kid mismatch")
        if "membership_seq" in expected:
            require(seq == expected["membership_seq"], "R9DSMBR: membership_seq mismatch")
        if "voter_node_ids_hex" in expected:
            require([v.hex() for v in voters] == expected["voter_node_ids_hex"], "R9DSMBR: voter list mismatch")
    return {
        "magic": "R9DSMBR\\0",
        "signer_kid": kid,
        "membership_seq": seq,
        "domain": domain,
        "cluster_id": cluster,
        "issuer_id": issuer,
        "voters": voters,
        "endpoints": endpoints,
        "config_digest": config_digest,
        "signature": signature,
        "tbs": tbs,
    }


def verify_membership_signature(parsed: dict, public_key_hex: str) -> str:
    try:
        from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
    except Exception:
        return "skipped-no-cryptography"
    key = Ed25519PublicKey.from_public_bytes(_decode_hex("membership public_key", public_key_hex, 32))
    key.verify(parsed["signature"], b"r9 domstate membership\x00" + parsed["tbs"])
    return "verified"


def validate_hard_state_record(record_hex: str, expected: dict | None = None) -> dict:
    raw = _parse_record_fields(record_hex, "R9DSHARD")
    require(len(raw) == 186, f"R9DSHARD: expected 186 bytes, got {len(raw)}")
    require(raw[0:9] == b"R9DSHARD\x00", "R9DSHARD: bad magic")
    term = _u64(raw, 9)
    require(term != 0, "R9DSHARD: current_term must be nonzero")
    present = raw[17]
    require(present in (0, 1), "R9DSHARD: voted_for_present must be 0 or 1")
    voted_for = raw[18:34]
    if present == 0:
        _zero(voted_for, "R9DSHARD: voted_for when absent")
    else:
        _nonzero(voted_for, "R9DSHARD: voted_for when present")
    config_digest = raw[34:66]
    _nonzero(config_digest, "R9DSHARD: config_digest")
    commit = _u64(raw, 66)
    applied = _u64(raw, 74)
    require(applied <= commit, "R9DSHARD: last_applied_index exceeds commit_index")
    snap_index = _u64(raw, 82)
    snap_term = _u64(raw, 90)
    snap_hash = raw[98:130]
    if snap_index == 0:
        require(snap_term == 0, "R9DSHARD: snapshot_term must be zero when snapshot_index is zero")
        _zero(snap_hash, "R9DSHARD: snapshot_hash when snapshot_index is zero")
    else:
        require(snap_term != 0, "R9DSHARD: snapshot_term must be nonzero")
        _nonzero(snap_hash, "R9DSHARD: snapshot_hash")
        require(snap_index <= commit, "R9DSHARD: snapshot_index exceeds commit_index")
    local_node = raw[130:146]
    _nonzero(local_node, "R9DSHARD: local_node_id")
    incarnation = _u64(raw, 146)
    require(incarnation != 0, "R9DSHARD: local_node_incarnation must be nonzero")
    digest = raw[154:186]
    expected_digest = blake3(b"r9 domstate hard\x00" + raw[0:154])
    require(digest == expected_digest, "R9DSHARD: trailing digest mismatch")
    if expected:
        if "current_term" in expected:
            require(term == expected["current_term"], "R9DSHARD: current_term mismatch")
        if "config_digest_hex" in expected:
            require(config_digest.hex() == expected["config_digest_hex"], "R9DSHARD: config_digest mismatch")
        if "commit_index" in expected:
            require(commit == expected["commit_index"], "R9DSHARD: commit_index mismatch")
        if "last_applied_index" in expected:
            require(applied == expected["last_applied_index"], "R9DSHARD: last_applied_index mismatch")
        if "snapshot_index" in expected:
            require(snap_index == expected["snapshot_index"], "R9DSHARD: snapshot_index mismatch")
        if "snapshot_term" in expected:
            require(snap_term == expected["snapshot_term"], "R9DSHARD: snapshot_term mismatch")
        if "snapshot_hash_hex" in expected:
            require(snap_hash.hex() == expected["snapshot_hash_hex"], "R9DSHARD: snapshot_hash mismatch")
    return {
        "magic": "R9DSHARD\\0",
        "current_term": term,
        "voted_for_present": present,
        "voted_for": voted_for,
        "config_digest": config_digest,
        "commit_index": commit,
        "last_applied_index": applied,
        "snapshot_index": snap_index,
        "snapshot_term": snap_term,
        "snapshot_hash": snap_hash,
        "local_node_id": local_node,
        "local_node_incarnation": incarnation,
        "digest": digest,
    }


def validate_log_entry(record_hex: str, expected_prev: bytes | None = None) -> dict:
    raw = _parse_record_fields(record_hex, "R9DSLOG")
    require(len(raw) >= 109, f"R9DSLOG: truncated ({len(raw)} bytes)")
    require(raw[0:8] == b"R9DSLOG\x00", "R9DSLOG: bad magic")
    term = _u64(raw, 8)
    require(term != 0, "R9DSLOG: term must be nonzero")
    index = _u64(raw, 16)
    require(index != 0, "R9DSLOG: index must be nonzero")
    prev_hash = raw[24:56]
    if index == 1:
        _zero(prev_hash, "R9DSLOG: prev_hash at index 1")
    else:
        _nonzero(prev_hash, "R9DSLOG: prev_hash")
        if expected_prev is not None:
            require(prev_hash == expected_prev, "R9DSLOG: prev_hash chain mismatch")
    kind = raw[56]
    require(kind in (0, 1), f"R9DSLOG: bad kind {kind}")
    request_id = raw[57:73]
    if kind == 0:
        _zero(request_id, "R9DSLOG: service_request_id for NoOp")
    else:
        _nonzero(request_id, "R9DSLOG: service_request_id for Command")
    payload_len = _u32(raw, 73)
    if kind == 0:
        require(payload_len == 0, "R9DSLOG: NoOp payload_len must be zero")
    else:
        require(1 <= payload_len <= MAX_LOG_PAYLOAD, f"R9DSLOG: payload_len out of bounds: {payload_len}")
    require(len(raw) == 109 + payload_len, f"R9DSLOG: exact length mismatch, expected {109 + payload_len}, got {len(raw)}")
    payload = raw[77 : 77 + payload_len]
    entry_hash = raw[77 + payload_len : 109 + payload_len]
    expected_hash = blake3(b"r9 domstate entry\x00" + raw[0 : 77 + payload_len])
    require(entry_hash == expected_hash, "R9DSLOG: entry_hash mismatch")
    return {
        "magic": "R9DSLOG\\0",
        "term": term,
        "index": index,
        "prev_hash": prev_hash,
        "kind": kind,
        "service_request_id": request_id,
        "payload": payload,
        "entry_hash": entry_hash,
    }


def validate_snapshot_record(record_hex: str, expected: dict | None = None) -> dict:
    raw = _parse_record_fields(record_hex, "R9DSSNP")
    require(len(raw) >= 232, f"R9DSSNP: truncated ({len(raw)} bytes)")
    require(raw[0:8] == b"R9DSSNP\x00", "R9DSSNP: bad magic")
    index = _u64(raw, 8)
    term = _u64(raw, 16)
    require(index != 0, "R9DSSNP: last_included_index must be nonzero")
    require(term != 0, "R9DSSNP: last_included_term must be nonzero")
    entry_hash = raw[24:56]
    _nonzero(entry_hash, "R9DSSNP: last_included_entry_hash")
    domain = raw[56:72]
    cluster = raw[72:88]
    config_digest = raw[88:120]
    for name, value in (("domain", domain), ("cluster_id", cluster), ("config_digest", config_digest)):
        _nonzero(value, f"R9DSSNP: {name}")
    state_len = _u32(raw, 120)
    require(1 <= state_len <= MAX_STATE_PAYLOAD, f"R9DSSNP: state_payload_len out of bounds: {state_len}")
    state_digest = raw[124:156]
    live_len = _u32(raw, 156)
    require(1 <= live_len <= MAX_LIVE_STATE, f"R9DSSNP: live_state_len out of bounds: {live_len}")
    live_digest = raw[160:192]
    reply_count = _u32(raw, 192)
    reply_bytes = _u32(raw, 196)
    require(reply_count <= MAX_SERVICE_REPLIES, f"R9DSSNP: live_dedup_reply_count exceeds 65536")
    require(reply_bytes <= MAX_SERVICE_REPLY_BYTES, "R9DSSNP: live_dedup_reply_bytes exceeds 64 MiB")
    if reply_count == 0:
        require(reply_bytes == 0, "R9DSSNP: reply bytes must be zero when count is zero")
    else:
        require(reply_bytes >= reply_count, "R9DSSNP: reply bytes smaller than reply count")
    end_state = 200 + state_len
    end_live = end_state + live_len
    require(len(raw) == end_live + 32, f"R9DSSNP: exact length mismatch, expected {end_live + 32}, got {len(raw)}")
    state_payload = raw[200:end_state]
    live_state = raw[end_state:end_live]
    require(state_digest == blake3(b"r9 domstate state\x00" + state_payload), "R9DSSNP: state_payload_digest mismatch")
    require(live_digest == blake3(b"r9 domstate live\x00" + live_state), "R9DSSNP: live_state_digest mismatch")
    digest = raw[end_live : end_live + 32]
    require(digest == blake3(b"r9 domstate snapshot\x00" + raw[0:end_live]), "R9DSSNP: snapshot digest mismatch")
    if expected:
        if "last_included_index" in expected:
            require(index == expected["last_included_index"], "R9DSSNP: last_included_index mismatch")
        if "last_included_term" in expected:
            require(term == expected["last_included_term"], "R9DSSNP: last_included_term mismatch")
        if "last_included_entry_hash_hex" in expected:
            require(entry_hash.hex() == expected["last_included_entry_hash_hex"], "R9DSSNP: last_included_entry_hash mismatch")
        if "config_digest_hex" in expected:
            require(config_digest.hex() == expected["config_digest_hex"], "R9DSSNP: config_digest mismatch")
    return {
        "magic": "R9DSSNP\\0",
        "last_included_index": index,
        "last_included_term": term,
        "last_included_entry_hash": entry_hash,
        "domain": domain,
        "cluster_id": cluster,
        "config_digest": config_digest,
        "state_payload": state_payload,
        "live_state": live_state,
        "live_dedup_reply_count": reply_count,
        "live_dedup_reply_bytes": reply_bytes,
        "digest": digest,
    }


def _validate_owner(kind: int, slot: int, uid: int, prefix: str) -> None:
    require(kind in (0, 1, 2, 3), f"{prefix}: bad owner kind {kind}")
    if kind in (0, 3):
        require(uid == 0, f"{prefix}: anonymous/system owner uid must be zero")
    elif kind == 1:
        require(slot == 0, f"{prefix}: domain member provider_slot must be zero")
        require(uid != 0, f"{prefix}: domain member uid must be nonzero")
    else:
        require(slot != 0, f"{prefix}: federated provider_slot must be nonzero")
        require(uid != 0, f"{prefix}: federated uid must be nonzero")


def validate_lease_record(record_hex: str, expected: dict | None = None) -> dict:
    raw = _parse_record_fields(record_hex, "R9DSLES")
    require(len(raw) == 268, f"R9DSLES: expected 268 bytes, got {len(raw)}")
    require(raw[0:8] == b"R9DSLES\x00", "R9DSLES: bad magic")
    domain = raw[8:24]
    issuer = raw[24:40]
    _nonzero(domain, "R9DSLES: domain")
    _nonzero(issuer, "R9DSLES: issuer_id")
    owner_kind = raw[40]
    provider_slot = _u16(raw, 41)
    uid = _u64(raw, 43)
    _validate_owner(owner_kind, provider_slot, uid, "R9DSLES")
    node = raw[51:67]
    _nonzero(node, "R9DSLES: serving_node_id")
    incarnation = _u64(raw, 67)
    require(incarnation != 0, "R9DSLES: node_incarnation must be nonzero")
    lease_id = raw[75:91]
    _nonzero(lease_id, "R9DSLES: lease_id")
    commit_term = _u64(raw, 91)
    commit_index = _u64(raw, 99)
    policy_seq = _u64(raw, 107)
    meter_gen = _u64(raw, 115)
    require(commit_term != 0, "R9DSLES: commit_term must be nonzero")
    require(commit_index != 0, "R9DSLES: commit_index must be nonzero")
    require(policy_seq != 0, "R9DSLES: policy_seq must be nonzero")
    require(meter_gen != 0, "R9DSLES: meter_generation must be nonzero")
    cursor = _u64(raw, 123)
    debt = _u64(raw, 131)
    byte_grant = _u64(raw, 139)
    op_grant = _u64(raw, 147)
    fid_grant = _u64(raw, 155)
    issue = _u64(raw, 163)
    expiry = _u64(raw, 171)
    budget = _u64(raw, 179)
    require(issue != 0, "R9DSLES: issue_unix_ms must be nonzero")
    require(expiry - issue == 30000, "R9DSLES: expiry must equal issue + 30,000 ms")
    require(budget <= 30_000_000_000, "R9DSLES: remaining_monotonic_budget_ns exceeds 30 s")
    state = raw[187]
    require(state in (0, 1, 2, 3, 4), f"R9DSLES: bad state {state}")
    acquire_id = raw[188:204]
    renew_id = raw[204:220]
    return_id = raw[220:236]
    _nonzero(acquire_id, "R9DSLES: acquire_request_id")
    if state == 1:
        _nonzero(renew_id, "R9DSLES: renew_request_id for Renewing")
    if state == 2:
        _nonzero(return_id, "R9DSLES: return_request_id for Returning")
    digest = raw[236:268]
    require(digest == blake3(b"r9 domstate lease\x00" + raw[0:236]), "R9DSLES: trailing digest mismatch")
    if expected:
        if "state" in expected:
            require(state == expected["state"], "R9DSLES: state mismatch")
        if "lease_id_hex" in expected:
            require(lease_id.hex() == expected["lease_id_hex"], "R9DSLES: lease_id mismatch")
        if "node_incarnation" in expected:
            require(incarnation == expected["node_incarnation"], "R9DSLES: node_incarnation mismatch")
    return {
        "magic": "R9DSLES\\0",
        "domain": domain,
        "issuer_id": issuer,
        "owner_kind": owner_kind,
        "provider_slot": provider_slot,
        "uid": uid,
        "serving_node_id": node,
        "node_incarnation": incarnation,
        "lease_id": lease_id,
        "commit_term": commit_term,
        "commit_index": commit_index,
        "policy_seq": policy_seq,
        "meter_generation": meter_gen,
        "gcra_cursor_rel_ns": cursor,
        "gcra_debt_rel_ns": debt,
        "byte_headroom_grant": byte_grant,
        "op_headroom_grant": op_grant,
        "fid_headroom_grant": fid_grant,
        "issue_unix_ms": issue,
        "expiry_unix_ms": expiry,
        "remaining_monotonic_budget_ns": budget,
        "state": state,
        "acquire_request_id": acquire_id,
        "renew_request_id": renew_id,
        "return_request_id": return_id,
        "digest": digest,
    }


def validate_session_record(record_hex: str, expected: dict | None = None) -> dict:
    raw = _parse_record_fields(record_hex, "R9DSSES")
    require(len(raw) >= 431, f"R9DSSES: truncated ({len(raw)} bytes)")
    require(raw[0:8] == b"R9DSSES\x00", "R9DSSES: bad magic")
    export_id = raw[8:24]
    session_id = raw[24:40]
    version = _u64(raw, 40)
    domain = raw[48:64]
    issuer = raw[64:80]
    for name, value in (("export_id", export_id), ("logical_session_id", session_id), ("domain", domain), ("issuer_id", issuer)):
        _nonzero(value, f"R9DSSES: {name}")
    require(version != 0, "R9DSSES: session_version must be nonzero")
    owner_kind = raw[80]
    provider_slot = _u16(raw, 81)
    uid = _u64(raw, 83)
    _validate_owner(owner_kind, provider_slot, uid, "R9DSSES")
    identity_digest = raw[91:123]
    policy_digest = raw[123:155]
    _nonzero(identity_digest, "R9DSSES: identity_binding_digest")
    _nonzero(policy_digest, "R9DSSES: policy_binding_digest")
    node = raw[155:171]
    incarnation = _u64(raw, 171)
    _nonzero(node, "R9DSSES: serving_node_id")
    require(incarnation != 0, "R9DSSES: serving_node_incarnation must be nonzero")
    quota_gcra = _u64(raw, 179)
    quota_bytes = _u64(raw, 187)
    quota_ops = _u64(raw, 195)
    selector_digest = raw[203:235]
    _nonzero(selector_digest, "R9DSSES: selector_digest")
    selector_gen = _u64(raw, 235)
    require(selector_gen != 0, "R9DSSES: selector_generation must be nonzero")
    detached_at = _u64(raw, 243)
    expires = _u64(raw, 251)
    detached_gen = _u64(raw, 259)
    if detached_at == 0:
        require(expires == 0, "R9DSSES: expires_at_unix_ms must be zero when attached")
        require(detached_gen == 0, "R9DSSES: detached_at_service_generation must be zero when attached")
    else:
        require(expires == detached_at + 300000, "R9DSSES: detached expiry must equal detached_at + 300,000 ms")
        require(detached_gen != 0, "R9DSSES: detached_at_service_generation must be nonzero when detached")
    hwm = _u64(raw, 267)
    fencing = _u64(raw, 275)
    require(fencing != 0, "R9DSSES: fencing_generation must be nonzero")
    fid_len = _u32(raw, 283)
    require(0 <= fid_len <= MAX_SESSION_FID_STATE, f"R9DSSES: fid_state_len out of bounds: {fid_len}")
    fid_digest = raw[287:319]
    stream_len = _u32(raw, 319)
    require(0 <= stream_len <= MAX_SESSION_STREAM_STATE, f"R9DSSES: stream_state_len out of bounds: {stream_len}")
    stream_digest = raw[323:355]
    ref_count = _u32(raw, 355)
    ref_bytes = _u32(raw, 359)
    refs_len = _u32(raw, 363)
    refs_digest = raw[367:399]
    require(ref_count <= MAX_SESSION_REFS, "R9DSSES: dedup_reply_ref_count exceeds 4096")
    require(ref_bytes <= MAX_SESSION_REFS_BYTES, "R9DSSES: dedup_reply_ref_bytes exceeds 64 MiB")
    require(refs_len == ref_count * 16, "R9DSSES: dedup_reply_refs_len must equal count * 16")
    require(refs_len <= MAX_SESSION_REFS * 16, "R9DSSES: dedup_reply_refs_len exceeds bound")
    end_fid = 399 + fid_len
    end_stream = end_fid + stream_len
    end_refs = end_stream + refs_len
    require(len(raw) == end_refs + 32, f"R9DSSES: exact length mismatch, expected {end_refs + 32}, got {len(raw)}")
    fid_state = raw[399:end_fid]
    stream_state = raw[end_fid:end_stream]
    refs_bytes = raw[end_stream:end_refs]
    require(fid_digest == blake3(b"r9 domstate session fids\x00" + fid_state), "R9DSSES: fid_state_digest mismatch")
    require(stream_digest == blake3(b"r9 domstate session streams\x00" + stream_state), "R9DSSES: stream_state_digest mismatch")
    require(refs_digest == blake3(b"r9 domstate session replies\x00" + refs_bytes), "R9DSSES: dedup_reply_refs_digest mismatch")
    refs = [refs_bytes[i * 16 : (i + 1) * 16] for i in range(ref_count)]
    for i, ref in enumerate(refs):
        _nonzero(ref, f"R9DSSES: dedup ref[{i}]")
    require(refs == sorted(set(refs)) and len(refs) == len(set(refs)), "R9DSSES: dedup refs must be sorted unique")
    digest = raw[end_refs : end_refs + 32]
    require(digest == blake3(b"r9 domstate session\x00" + raw[0:end_refs]), "R9DSSES: trailing digest mismatch")
    if expected:
        if "session_version" in expected:
            require(version == expected["session_version"], "R9DSSES: session_version mismatch")
        if "export_id_hex" in expected:
            require(export_id.hex() == expected["export_id_hex"], "R9DSSES: export_id mismatch")
        if "logical_session_id_hex" in expected:
            require(session_id.hex() == expected["logical_session_id_hex"], "R9DSSES: logical_session_id mismatch")
    return {
        "magic": "R9DSSES\\0",
        "export_id": export_id,
        "logical_session_id": session_id,
        "session_version": version,
        "domain": domain,
        "issuer_id": issuer,
        "owner_kind": owner_kind,
        "provider_slot": provider_slot,
        "uid": uid,
        "identity_binding_digest": identity_digest,
        "policy_binding_digest": policy_digest,
        "serving_node_id": node,
        "serving_node_incarnation": incarnation,
        "quota_gcra_debt_rel_ns": quota_gcra,
        "quota_byte_debt": quota_bytes,
        "quota_op_debt": quota_ops,
        "selector_digest": selector_digest,
        "selector_generation": selector_gen,
        "detached_at_unix_ms": detached_at,
        "expires_at_unix_ms": expires,
        "detached_at_service_generation": detached_gen,
        "operation_journal_high_water_mark": hwm,
        "fencing_generation": fencing,
        "fid_state": fid_state,
        "stream_state": stream_state,
        "refs_bytes": refs_bytes,
        "dedup_reply_ref_count": ref_count,
        "dedup_reply_ref_bytes": ref_bytes,
        "dedup_reply_refs": refs,
        "digest": digest,
    }


def validate_operation_record(record_hex: str, expected: dict | None = None) -> dict:
    raw = _parse_record_fields(record_hex, "R9DSOPR")
    require(len(raw) >= 97 + 32, f"R9DSOPR: truncated ({len(raw)} bytes)")
    require(raw[0:8] == b"R9DSOPR\x00", "R9DSOPR: bad magic")
    kind = raw[8]
    require(kind in (1, 2, 3), f"R9DSOPR: bad kind {kind}")
    export_id = raw[9:25]
    session_id = raw[25:41]
    op_id = raw[41:57]
    version = _u64(raw, 57)
    fingerprint = raw[65:97]
    for name, value in (("export_id", export_id), ("logical_session_id", session_id), ("operation_id", op_id)):
        _nonzero(value, f"R9DSOPR: {name}")
    require(version != 0, "R9DSOPR: session_version must be nonzero")
    _nonzero(fingerprint, "R9DSOPR: request_fingerprint")
    result = {
        "magic": "R9DSOPR\\0",
        "kind": kind,
        "export_id": export_id,
        "logical_session_id": session_id,
        "operation_id": op_id,
        "session_version": version,
        "request_fingerprint": fingerprint,
    }
    if kind == 1:
        require(len(raw) >= 215, "R9DSOPR Intent: truncated")
        opcode = _u16(raw, 97)
        require(opcode in (112, 114, 118, 120, 122, 126, 130, 132), f"R9DSOPR Intent: nonmutating opcode {opcode}")
        dev = _u32(raw, 99)
        devno = _u32(raw, 103)
        qid_path = _u64(raw, 107)
        reservation = raw[115:131]
        _nonzero(reservation, "R9DSOPR Intent: quota_reservation_id")
        preconditions = raw[131:163]
        _nonzero(preconditions, "R9DSOPR Intent: expected_preconditions_digest")
        backend_token = raw[163:179]
        _nonzero(backend_token, "R9DSOPR Intent: backend_token")
        op_len = _u32(raw, 179)
        require(1 <= op_len <= MAX_OPR_CANONICAL_OP, f"R9DSOPR Intent: canonical_operation_len out of bounds: {op_len}")
        end = 183 + op_len
        require(len(raw) == end + 32, f"R9DSOPR Intent: exact length mismatch, expected {end + 32}, got {len(raw)}")
        canonical_op = raw[183:end]
        digest = raw[end : end + 32]
        require(digest == blake3(b"r9 domstate opr\x00" + raw[0:end]), "R9DSOPR Intent: trailing digest mismatch")
        result.update(
            {
                "opcode": opcode,
                "dev": dev,
                "devno": devno,
                "qid_path": qid_path,
                "quota_reservation_id": reservation,
                "expected_preconditions_digest": preconditions,
                "backend_token": backend_token,
                "canonical_operation": canonical_op,
                "digest": digest,
            }
        )
    elif kind == 2:
        require(len(raw) >= 139 + 32, "R9DSOPR Completion: truncated")
        actual_bytes = _u64(raw, 97)
        actual_ops = _u64(raw, 105)
        actual_fid_delta = int.from_bytes(raw[113:117], "little", signed=True)
        reservation = raw[117:133]
        _nonzero(reservation, "R9DSOPR Completion: quota_reservation_id")
        reply_total = _u32(raw, 133)
        chunk_count = _u16(raw, 137)
        require(reply_total <= MAX_REPLY_BYTES, "R9DSOPR Completion: reply exceeds 16 MiB")
        require(chunk_count <= MAX_REPLY_CHUNKS, "R9DSOPR Completion: chunk count exceeds 256")
        if reply_total == 0:
            require(chunk_count == 0, "R9DSOPR Completion: zero reply requires zero chunks")
        else:
            require(chunk_count >= 1, "R9DSOPR Completion: nonzero reply requires chunks")
        off = 139
        chunks = []
        for i in range(chunk_count):
            require(len(raw) >= off + 4 + 32, f"R9DSOPR Completion: chunk {i} truncated")
            clen = _u32(raw, off)
            require(1 <= clen <= MAX_REPLY_CHUNK, f"R9DSOPR Completion: chunk {i} length out of bounds")
            require(len(raw) >= off + 4 + clen + 32, f"R9DSOPR Completion: chunk {i} data truncated")
            chunk = raw[off + 4 : off + 4 + clen]
            chunks.append(chunk)
            off += 4 + clen
        require(sum(len(c) for c in chunks) == reply_total, "R9DSOPR Completion: chunk lengths do not sum to reply_total_len")
        end = off
        require(len(raw) == end + 32, f"R9DSOPR Completion: exact length mismatch, expected {end + 32}, got {len(raw)}")
        digest = raw[end : end + 32]
        require(digest == blake3(b"r9 domstate opr\x00" + raw[0:end]), "R9DSOPR Completion: trailing digest mismatch")
        result.update(
            {
                "actual_bytes": actual_bytes,
                "actual_ops": actual_ops,
                "actual_fid_delta": actual_fid_delta,
                "quota_reservation_id": reservation,
                "reply_total_len": reply_total,
                "reply_chunk_count": chunk_count,
                "reply_chunks": chunks,
                "reply_bytes": b"".join(chunks),
                "digest": digest,
            }
        )
    else:
        require(len(raw) >= 166, "R9DSOPR Fence: truncated")
        unresolved = raw[97:129]
        _nonzero(unresolved, "R9DSOPR Fence: unresolved_intent_digest")
        reason = raw[129]
        require(1 <= reason <= 4, f"R9DSOPR Fence: bad reason {reason}")
        detail_len = _u32(raw, 130)
        require(detail_len <= MAX_FENCE_DETAIL, "R9DSOPR Fence: detail_len exceeds 1024")
        end = 134 + detail_len
        require(len(raw) == end + 32, f"R9DSOPR Fence: exact length mismatch, expected {end + 32}, got {len(raw)}")
        detail = raw[134:end]
        try:
            detail.decode("utf-8")
        except UnicodeDecodeError as exc:
            raise ContractError(f"R9DSOPR Fence: detail is not valid UTF-8: {exc}") from exc
        digest = raw[end : end + 32]
        require(digest == blake3(b"r9 domstate opr\x00" + raw[0:end]), "R9DSOPR Fence: trailing digest mismatch")
        result.update(
            {
                "unresolved_intent_digest": unresolved,
                "reason": reason,
                "detail": detail,
                "digest": digest,
            }
        )
    if expected:
        if "kind" in expected:
            require(kind == expected["kind"], "R9DSOPR: kind mismatch")
        if "operation_id_hex" in expected:
            require(op_id.hex() == expected["operation_id_hex"], "R9DSOPR: operation_id mismatch")
    return result


def validate_migration_record(record_hex: str, expected: dict | None = None) -> dict:
    raw = _parse_record_fields(record_hex, "R9DSMIG")
    require(len(raw) == 385, f"R9DSMIG: expected 385 bytes, got {len(raw)}")
    require(raw[0:8] == b"R9DSMIG\x00", "R9DSMIG: bad magic")
    migration_id = raw[8:24]
    prepare_id = raw[24:40]
    commit_id = raw[40:56]
    abort_id = raw[56:72]
    domain = raw[72:88]
    cluster = raw[88:104]
    src_node = raw[104:120]
    src_inc = _u64(raw, 120)
    dst_node = raw[128:144]
    dst_inc = _u64(raw, 144)
    export_id = raw[152:168]
    session_id = raw[168:184]
    session_version = _u64(raw, 184)
    nonce = _u64(raw, 192)
    caller_digest = raw[200:232]
    swap_fp = raw[232:264]
    fid_digest = raw[264:296]
    req_bytes = _u64(raw, 296)
    req_ops = _u64(raw, 304)
    req_fids = _u64(raw, 312)
    req_streams = _u64(raw, 320)
    hwm = _u64(raw, 328)
    issued = _u64(raw, 336)
    expires = _u64(raw, 344)
    state = raw[352]
    digest = raw[353:385]
    for name, value in (
        ("migration_id", migration_id),
        ("prepare_request_id", prepare_id),
        ("domain", domain),
        ("cluster_id", cluster),
        ("src_node_id", src_node),
        ("dst_node_id", dst_node),
        ("export_id", export_id),
        ("logical_session_id", session_id),
    ):
        _nonzero(value, f"R9DSMIG: {name}")
    require(src_node != dst_node, "R9DSMIG: source and destination NodeIds must differ")
    require(src_inc != 0, "R9DSMIG: src_node_incarnation must be nonzero")
    require(dst_inc != 0, "R9DSMIG: dst_node_incarnation must be nonzero")
    require(session_version != 0, "R9DSMIG: expected_session_version must be nonzero")
    require(nonce != 0, "R9DSMIG: batch_nonce must be nonzero")
    for name, value in (
        ("caller_context_digest", caller_digest),
        ("live_swap_request_fingerprint", swap_fp),
        ("fid_stream_state_digest", fid_digest),
    ):
        _nonzero(value, f"R9DSMIG: {name}")
    require(issued != 0, "R9DSMIG: issued_unix_ms must be nonzero")
    require(expires - issued == 30000, "R9DSMIG: expiry must equal issued + 30,000 ms")
    require(state in (0, 1, 2), f"R9DSMIG: bad state {state}")
    if state == 0:
        _zero(commit_id, "R9DSMIG: commit_request_id for Prepared")
        _zero(abort_id, "R9DSMIG: abort_request_id for Prepared")
    elif state == 1:
        _nonzero(commit_id, "R9DSMIG: commit_request_id for Committed")
        _zero(abort_id, "R9DSMIG: abort_request_id for Committed")
    else:
        _zero(commit_id, "R9DSMIG: commit_request_id for Aborted")
        _nonzero(abort_id, "R9DSMIG: abort_request_id for Aborted")
    require(digest == blake3(b"r9 domstate migration\x00" + raw[0:353]), "R9DSMIG: trailing digest mismatch")
    if expected:
        if "state" in expected:
            require(state == expected["state"], "R9DSMIG: state mismatch")
        if "migration_id_hex" in expected:
            require(migration_id.hex() == expected["migration_id_hex"], "R9DSMIG: migration_id mismatch")
    return {
        "magic": "R9DSMIG\\0",
        "migration_id": migration_id,
        "prepare_request_id": prepare_id,
        "commit_request_id": commit_id,
        "abort_request_id": abort_id,
        "domain": domain,
        "cluster_id": cluster,
        "src_node_id": src_node,
        "src_node_incarnation": src_inc,
        "dst_node_id": dst_node,
        "dst_node_incarnation": dst_inc,
        "export_id": export_id,
        "logical_session_id": session_id,
        "expected_session_version": session_version,
        "batch_nonce": nonce,
        "caller_context_digest": caller_digest,
        "live_swap_request_fingerprint": swap_fp,
        "fid_stream_state_digest": fid_digest,
        "required_resource_vector": {
            "bytes": req_bytes,
            "operations": req_ops,
            "fids": req_fids,
            "streams": req_streams,
        },
        "operation_journal_high_water_mark": hwm,
        "issued_unix_ms": issued,
        "expires_unix_ms": expires,
        "state": state,
        "digest": digest,
    }


# --- fixture validation helpers ---


def _section(fixture: dict, key: str, kind: type = dict):
    require(isinstance(fixture, dict), "fixture root must be an object")
    value = fixture.get(key)
    require(isinstance(value, kind), f"missing or malformed section {key!r}")
    return value


def _check_no_secret_keys(value, path: str = "fixture") -> None:
    if isinstance(value, dict):
        for key, child in value.items():
            lowered = str(key).lower()
            for bad in ("seed", "private_key", "secret_key", "signing_key", "noise_key", "capability_token"):
                require(bad not in lowered, f"{path}.{key}: forbidden secret-like fixture key")
            _check_no_secret_keys(child, f"{path}.{key}")
    elif isinstance(value, list):
        for i, child in enumerate(value):
            _check_no_secret_keys(child, f"{path}[{i}]")


def _expect_tamper_rejected(tamper: dict, validator, label: str, *args, **kwargs) -> None:
    require(isinstance(tamper, dict), f"{label}: tamper entry must be object")
    hex_value = tamper.get("record_hex") or tamper.get("hex")
    require(isinstance(hex_value, str), f"{label}: tamper entry missing hex")
    expected_error = str(tamper.get("expected_error", "")).lower()
    try:
        validator(hex_value, *args, **kwargs)
    except ContractError as exc:
        message = str(exc).lower()
        if expected_error:
            require(expected_error in message, f"{label}: tamper {tamper.get('name')} rejected with unexpected error {exc!r}")
        return
    except Exception as exc:
        raise ContractError(f"{label}: tamper {tamper.get('name')} raised non-contract error {exc!r}") from exc
    raise ContractError(f"{label}: tamper {tamper.get('name')} was accepted")


def _validate_operation_id_section(fixture: dict) -> None:
    section = _section(fixture, "operation_id")
    ext = section.get("extension")
    feature = section.get("feature")
    require(isinstance(ext, dict) and isinstance(feature, dict), "operation_id: extension/feature missing")
    require(ext.get("name") == "EXT_OPERATION_ID", "operation_id: extension name")
    require(ext.get("bit") == 11, "operation_id: extension bit must be 11")
    require(ext.get("mask") == 0x0800, "operation_id: extension mask must be 0x0800")
    require(ext.get("value_len") == 16, "operation_id: value_len must be 16")
    require(ext.get("record_len") == 24, "operation_id: record_len must be 24")
    require(ext.get("padding_len") == 4, "operation_id: padding_len must be 4")
    require(feature.get("name") == "FEAT_OPERATION_ID", "operation_id: feature name")
    require(feature.get("bit") == 6, "operation_id: feature bit must be 6")
    require(feature.get("mask") == 0x40, "operation_id: feature mask must be 0x40")
    errors = section.get("errors")
    require(isinstance(errors, dict), "operation_id: errors map missing")
    for key, expected in (
        ("required", "operation id required"),
        ("unsupported", "operation id unsupported"),
        ("conflict", "operation id conflict"),
        ("journal_full", "operation journal full"),
        ("invalid", "operation id invalid"),
    ):
        require(errors.get(key) == expected, f"operation_id: error {key} must be {expected!r}")
    good_hex = ext.get("good_tlv_hex")
    require(isinstance(good_hex, str), "operation_id: good_tlv_hex missing")
    good_raw = _decode_hex("operation_id.good_tlv_hex", good_hex, 24)
    require(good_raw[0] == 11 and good_raw[1] == 0 and _u16(good_raw, 2) == 16, "operation_id: good TLV header")
    require(any(good_raw[4:20]), "operation_id: good TLV ID nonzero")
    _zero(good_raw[20:24], "operation_id: good TLV padding")
    require(evaluate_operation_id_tlv(good_hex) is None, "operation_id: good TLV rejected")
    negatives = section.get("negatives")
    require(isinstance(negatives, list) and len(negatives) >= 5, "operation_id: negatives missing")
    names = set()
    for case in negatives:
        require(isinstance(case, dict), "operation_id: negative entry must be object")
        name = case.get("name")
        require(isinstance(name, str) and name, "operation_id: negative missing name")
        names.add(name)
        expected = case.get("expected_error")
        require(isinstance(expected, str) and expected, f"operation_id: negative {name} missing expected_error")
        tlv_hex = case.get("tlv_hex")
        frame_kind = case.get("frame_kind", "request")
        mutating = case.get("mutating", True)
        negotiated = case.get("feature_negotiated", True)
        got = evaluate_operation_id_tlv(
            tlv_hex,
            frame_kind=frame_kind,
            mutating=mutating,
            feature_negotiated=negotiated,
        )
        require(got == expected, f"operation_id: negative {name} produced {got!r}, expected {expected!r}")
    required_names = {"zero_id", "bad_length", "bad_padding", "wrong_feature", "reply_echo"}
    require(required_names <= names, f"operation_id: missing required negative cases {sorted(required_names - names)}")


def _validate_classification(fixture: dict) -> None:
    section = _section(fixture, "mutator_classification")
    required = section.get("required")
    exempt = section.get("not_permitted_not_required")
    require(isinstance(required, list) and isinstance(exempt, list), "mutator_classification: required/exempt lists missing")
    shape_ids = set()
    required_opcodes = set()
    for item in required:
        require(isinstance(item, dict), "mutator_classification: required item must be object")
        shape = item.get("shape")
        require(isinstance(shape, str) and shape not in shape_ids, f"mutator_classification: duplicate/missing shape {shape!r}")
        shape_ids.add(shape)
        require(isinstance(item.get("opcode"), int), f"mutator_classification: {shape} missing opcode")
        require(isinstance(item.get("request"), str) and item.get("request"), f"mutator_classification: {shape} missing request")
        require(isinstance(item.get("condition"), str) and item.get("condition"), f"mutator_classification: {shape} missing condition")
        required_opcodes.add(item["opcode"])
    for item in exempt:
        require(isinstance(item, dict), "mutator_classification: exempt item must be object")
        shape = item.get("shape")
        require(isinstance(shape, str) and shape not in shape_ids, f"mutator_classification: duplicate/missing shape {shape!r}")
        shape_ids.add(shape)
        require(isinstance(item.get("opcode"), int), f"mutator_classification: {shape} missing opcode")
        require(isinstance(item.get("request"), str) and item.get("request"), f"mutator_classification: {shape} missing request")
    require({112, 114, 118, 122, 126, 120, 132, 130} <= required_opcodes, "mutator_classification: required opcode coverage incomplete")
    exempt_shapes = " ".join(f"{i.get('request','')} {i.get('condition','')}".lower() for i in exempt)
    for token in ("read", "walk", "stat", "ordinary clunk", "flush", "rekey", "lease control", "attach", "rebind", "sync"):
        require(token in exempt_shapes, f"mutator_classification: missing exempt shape for {token}")
    rules = section.get("rules")
    require(isinstance(rules, dict), "mutator_classification: rules missing")
    require(rules.get("default") == "not permitted and not required", "mutator_classification: default rule mismatch")
    require(rules.get("required") == "operation id required", "mutator_classification: required rule mismatch")
    require(rules.get("unsupported") == "operation id unsupported", "mutator_classification: unsupported rule mismatch")
    require(rules.get("extra_on_plain_or_reply") == "operation id invalid", "mutator_classification: extra rule mismatch")


def _validate_fingerprints(fixture: dict) -> dict:
    section = _section(fixture, "fingerprints")
    require(section.get("label") == "r9 aead op fingerprint\\0", "fingerprints: label mismatch")
    exclusions = section.get("exclusions")
    require(isinstance(exclusions, list), "fingerprints: exclusions missing")
    lower_excl = {str(x).lower() for x in exclusions}
    for token in ("tag", "route", "transport_sequence", "capability_token", "deadline", "rotating_handle", "session_version", "tlv_padding"):
        require(token in lower_excl, f"fingerprints: exclusion missing {token}")
    cases = section.get("cases")
    require(isinstance(cases, list) and len(cases) >= 4, "fingerprints: need several golden cases")
    result = {}
    opcodes = set()
    for case in cases:
        require(isinstance(case, dict), "fingerprints: case must be object")
        name = case.get("name")
        require(isinstance(name, str) and name, "fingerprints: case missing name")
        opcode = case.get("opcode")
        require(isinstance(opcode, int) and 0 <= opcode <= 0xFFFF, f"fingerprints: {name} bad opcode")
        opcodes.add(opcode)
        canonical_hex = case.get("canonical_operation_hex")
        require(isinstance(canonical_hex, str), f"fingerprints: {name} missing canonical_operation_hex")
        canonical = _decode_hex(f"fingerprints.{name}.canonical_operation_hex", canonical_hex)
        expected = blake3_hex(b"r9 aead op fingerprint\x00" + opcode.to_bytes(2, "little") + canonical)
        got = case.get("fingerprint_hex")
        require(isinstance(got, str) and got == expected, f"fingerprints: {name} digest mismatch")
        if "opcode_le_hex" in case:
            require(case["opcode_le_hex"] == opcode.to_bytes(2, "little").hex(), f"fingerprints: {name} opcode_le_hex mismatch")
        result[name] = bytes.fromhex(expected)
    require({112, 118, 122, 130} <= opcodes, "fingerprints: missing Topen/Twrite/Tremove/Tcompound cases")
    return result


def _validate_compound(fixture: dict) -> None:
    section = _section(fixture, "compound")
    equota = section.get("equota_refusal")
    prefix = section.get("non_quota_prefix")
    require(isinstance(equota, dict) and isinstance(prefix, dict), "compound: golden cases missing")
    require(equota.get("status") == 122, "compound: equota status must be 122")
    require(equota.get("status_name") == "COMPOUND_EQUOTA", "compound: status_name")
    require(equota.get("errno_name") == "EDQUOT", "compound: EDQUOT name")
    require(equota.get("num_completed") == 0, "compound: equota num_completed must be 0")
    require(equota.get("result_stream_hex") == "", "compound: equota result_stream must be empty")
    body = _decode_hex("compound.equota_refusal.body_hex", equota.get("body_hex", ""))
    require(body == b"\x00\x00\x7a\x00", "compound: equota body must be num_completed=0 status=122")
    require(prefix.get("status") == 5, "compound: non-quota prefix status unchanged (5)")
    require(prefix.get("num_completed") == 1, "compound: non-quota prefix num_completed unchanged (1)")
    stream_hex = prefix.get("result_stream_hex")
    require(isinstance(stream_hex, str) and stream_hex, "compound: non-quota prefix result_stream missing")
    prefix_body = _decode_hex("compound.non_quota_prefix.body_hex", prefix.get("body_hex", ""))
    require(prefix_body[:4] == b"\x01\x00\x05\x00", "compound: non-quota prefix body header")
    require(prefix_body[4:].hex() == stream_hex, "compound: non-quota prefix body stream mismatch")
    frame = _decode_hex("compound.non_quota_prefix.result_stream_hex", stream_hex)
    require(len(frame) >= 7 and _u32(frame, 0) == len(frame) and frame[4] == 121, "compound: prefix frame must be a plain Rclunk frame")
    statuses = section.get("existing_statuses")
    require(isinstance(statuses, dict), "compound: existing_statuses missing")
    for code, name in (("0", "OK"), ("2", "ENOENT"), ("5", "EIO"), ("13", "EACCES"), ("22", "EINVAL")):
        require(statuses.get(code) == name, f"compound: existing status {code} unchanged")


def _validate_membership(fixture: dict) -> dict:
    section = _section(fixture, "membership")
    record_hex = section.get("record_hex")
    require(isinstance(record_hex, str), "membership: record_hex missing")
    parsed = validate_membership_record(record_hex, expected=section)
    require(section.get("magic") == MAGICS["membership"], "membership: magic label mismatch")
    require(section.get("voter_count") == 3, "membership: voter_count must be 3")
    require(section.get("quorum") == 2, "membership: quorum must be 2")
    require(section.get("config_digest_hex") == parsed["config_digest"].hex(), "membership: config_digest_hex mismatch")
    require(section.get("canonical_tbs_hex") == parsed["tbs"].hex(), "membership: canonical_tbs_hex mismatch")
    require(section.get("signature_hex") == parsed["signature"].hex(), "membership: signature_hex mismatch")
    pub = section.get("public_key_hex")
    require(isinstance(pub, str), "membership: public key missing")
    _decode_hex("membership.public_key_hex", pub, 32)
    require(section.get("signature_domain") == "r9 domstate membership\\0", "membership: signature domain")
    require(section.get("config_domain") == "r9 domstate config\\0", "membership: config domain")
    try:
        status = verify_membership_signature(parsed, pub)
    except Exception as exc:
        raise ContractError(f"membership: signature verification failed: {exc}") from exc
    require(status in ("verified", "skipped-no-cryptography"), "membership: signature verification unsupported")
    tamper = section.get("tamper")
    require(isinstance(tamper, list) and tamper, "membership: tamper cases missing")
    for case in tamper:
        _expect_tamper_rejected(case, validate_membership_record, "membership", public_key_hex=pub)
    return parsed


def _validate_raft(fixture: dict, membership: dict) -> dict:
    section = _section(fixture, "raft")
    hard = section.get("hard_state")
    entries = section.get("log_entries")
    snap = section.get("snapshot")
    require(isinstance(hard, dict) and isinstance(entries, list) and len(entries) >= 3 and isinstance(snap, dict), "raft: structure missing")
    hard_hex = hard.get("record_hex")
    require(isinstance(hard_hex, str), "raft: hard_state record_hex missing")
    snap_hex = snap.get("record_hex")
    require(isinstance(snap_hex, str), "raft: snapshot record_hex missing")
    parsed_snap = validate_snapshot_record(snap_hex, expected={"last_included_index": snap.get("last_included_index"), "last_included_term": snap.get("last_included_term"), "last_included_entry_hash_hex": snap.get("last_included_entry_hash_hex"), "config_digest_hex": membership["config_digest"].hex()})
    require(snap.get("magic") == MAGICS["snapshot"], "raft: snapshot magic label")
    parsed_entries = []
    prev = None
    for i, entry in enumerate(entries):
        require(isinstance(entry, dict), "raft: log entry must be object")
        hex_value = entry.get("record_hex")
        require(isinstance(hex_value, str), "raft: log entry missing record_hex")
        parsed = validate_log_entry(hex_value, expected_prev=prev)
        require(entry.get("magic") == MAGICS["log"], "raft: log magic label")
        require(parsed["index"] == entry.get("index"), f"raft: log entry {i} index mismatch")
        require(parsed["term"] == entry.get("term"), f"raft: log entry {i} term mismatch")
        require(parsed["kind"] == entry.get("kind"), f"raft: log entry {i} kind mismatch")
        if i + 1 < len(entries):
            prev = parsed["entry_hash"]
        parsed_entries.append(parsed)
    require(parsed_entries[0]["index"] == 1 and not any(parsed_entries[0]["prev_hash"]), "raft: first log entry must be index 1 with zero prev hash")
    for a, b in zip(parsed_entries, parsed_entries[1:]):
        require(b["index"] == a["index"] + 1, "raft: log indices must be contiguous")
        require(b["prev_hash"] == a["entry_hash"], "raft: log hash chain mismatch")
    require(parsed_snap["last_included_entry_hash"] == parsed_entries[0]["entry_hash"], "raft: snapshot entry hash does not match index 1")
    parsed_hard = validate_hard_state_record(
        hard_hex,
        expected={
            "current_term": hard.get("current_term"),
            "config_digest_hex": membership["config_digest"].hex(),
            "commit_index": hard.get("commit_index"),
            "last_applied_index": hard.get("last_applied_index"),
            "snapshot_index": snap.get("last_included_index"),
            "snapshot_term": snap.get("last_included_term"),
            "snapshot_hash_hex": parsed_snap["digest"].hex(),
        },
    )
    require(hard.get("magic") == MAGICS["hard_state"], "raft: hard magic label")
    require(parsed_hard["local_node_id"] in membership["voters"], "raft: local node not in static membership")
    current_term = parsed_hard["current_term"]
    require(parsed_entries[1]["index"] == 2 and parsed_entries[1]["term"] == current_term and parsed_entries[1]["kind"] == 0, "raft: current-term no-op missing before command")
    require(parsed_entries[2]["term"] == current_term and parsed_entries[2]["kind"] == 1, "raft: command must follow current-term no-op")
    for case in hard.get("tamper", []):
        _expect_tamper_rejected(case, validate_hard_state_record, "raft.hard_state")
    for entry in entries:
        for case in entry.get("tamper", []):
            _expect_tamper_rejected(case, validate_log_entry, "raft.log")
    for case in snap.get("tamper", []):
        _expect_tamper_rejected(case, validate_snapshot_record, "raft.snapshot")
    barriers = section.get("barriers")
    require(isinstance(barriers, list) and barriers, "raft: barrier list missing")
    joined = " | ".join(str(x) for x in barriers)
    for phrase in ("append", "commit-index", "apply", "snapshot", "current-term no-op"):
        require(phrase in joined.lower(), f"raft: barrier list missing {phrase}")
    require(parsed_entries[1]["service_request_id"] == b"\x00" * 16, "raft: NoOp carries no request id")
    return {"hard": parsed_hard, "entries": parsed_entries, "snapshot": parsed_snap}


def _validate_lease(fixture: dict) -> dict:
    section = _section(fixture, "lease")
    record_hex = section.get("record_hex")
    require(isinstance(record_hex, str), "lease: record_hex missing")
    parsed = validate_lease_record(record_hex, expected=section)
    require(section.get("magic") == MAGICS["lease"], "lease: magic label")
    states = section.get("states")
    require(states == {"Active": 0, "Renewing": 1, "Returning": 2, "Expired": 3, "Revoked": 4}, "lease: state enum mismatch")
    transitions = section.get("transitions")
    require(isinstance(transitions, list), "lease: transitions missing")
    for expected in ("Active -> Renewing -> Active", "Active|Renewing -> Returning -> Expired", "Active|Renewing -> Expired", "Active|Renewing|Returning -> Revoked"):
        require(expected in transitions, f"lease: transition missing {expected}")
    for case in section.get("tamper", []):
        _expect_tamper_rejected(case, validate_lease_record, "lease")
    return parsed


def _validate_session(fixture: dict) -> dict:
    section = _section(fixture, "session")
    record_hex = section.get("record_hex")
    require(isinstance(record_hex, str), "session: record_hex missing")
    parsed = validate_session_record(record_hex, expected=section)
    require(section.get("magic") == MAGICS["session"], "session: magic label")
    inputs = section.get("inputs")
    require(isinstance(inputs, dict), "session: inputs missing")
    for field, label, parsed_key in (
        ("identity_binding_input_hex", "r9 domstate identity\\0", "identity_binding_digest"),
        ("policy_binding_input_hex", "r9 domstate policy\\0", "policy_binding_digest"),
        ("selector_input_hex", "r9 domstate selector\\0", "selector_digest"),
        ("fid_state_hex", "r9 domstate session fids\\0", "fid_state"),
        ("stream_state_hex", "r9 domstate session streams\\0", "stream_state"),
        ("dedup_reply_refs_hex", "r9 domstate session replies\\0", "refs_bytes"),
    ):
        value = inputs.get(field)
        require(isinstance(value, str), f"session: inputs.{field} missing")
        raw = _decode_hex(f"session.inputs.{field}", value)
        if parsed_key in ("identity_binding_digest", "policy_binding_digest", "selector_digest"):
            expected = blake3(_label_bytes(label) + raw)
            require(parsed[parsed_key] == expected, f"session: {parsed_key} does not match input digest")
        else:
            require(parsed[parsed_key] == raw, f"session: {parsed_key} does not match input bytes")
    forbidden = section.get("forbidden_fields")
    require(isinstance(forbidden, list), "session: forbidden_fields missing")
    forbidden_text = " ".join(str(x).lower() for x in forbidden)
    for token in ("secrets", "noise keys", "raw capability tokens", "arc", "vfs", "raw monotonic timestamps"):
        require(token in forbidden_text, f"session: forbidden field list missing {token}")
    for case in section.get("tamper", []):
        _expect_tamper_rejected(case, validate_session_record, "session")
    return parsed


def _validate_operation_journal(fixture: dict, fingerprints: dict) -> dict:
    section = _section(fixture, "operation_journal")
    intent = section.get("intent")
    completion = section.get("completion")
    fence = section.get("fence")
    require(isinstance(intent, dict) and isinstance(completion, dict) and isinstance(fence, dict), "operation_journal: records missing")
    parsed_intent = validate_operation_record(intent.get("record_hex", ""), expected={"kind": 1, "operation_id_hex": intent.get("operation_id_hex")})
    parsed_completion = validate_operation_record(completion.get("record_hex", ""), expected={"kind": 2, "operation_id_hex": completion.get("operation_id_hex")})
    parsed_fence = validate_operation_record(fence.get("record_hex", ""), expected={"kind": 3, "operation_id_hex": fence.get("operation_id_hex")})
    for name, parsed, record, magic_name in (
        ("intent", parsed_intent, intent, "operation"),
        ("completion", parsed_completion, completion, "operation"),
        ("fence", parsed_fence, fence, "operation"),
    ):
        require(record.get("magic") == MAGICS[magic_name], f"operation_journal: {name} magic label")
    for key in ("export_id", "logical_session_id", "operation_id", "session_version", "request_fingerprint"):
        require(getattr(parsed_intent, "__getitem__")(key) == parsed_completion[key] == parsed_fence[key], f"operation_journal: scope/fingerprint mismatch in {key}")
    fp = fingerprints.get("twrite_hello")
    require(fp is not None and parsed_intent["request_fingerprint"] == fp, "operation_journal: intent fingerprint does not match Twrite golden")
    require(parsed_intent["canonical_operation"] == bytes.fromhex(fixture["fingerprints"]["cases"][[c["name"] for c in fixture["fingerprints"]["cases"]].index("twrite_hello")]["canonical_operation_hex"]), "operation_journal: intent canonical operation mismatch")
    require(parsed_fence["unresolved_intent_digest"] == parsed_intent["digest"], "operation_journal: fence unresolved intent digest mismatch")
    require(parsed_completion["quota_reservation_id"] == parsed_intent["quota_reservation_id"], "operation_journal: completion reservation mismatch")
    require(parsed_intent["quota_reservation_id"] == bytes.fromhex(intent.get("quota_reservation_id_hex", "")), "operation_journal: intent reservation field mismatch")
    kinds = section.get("kinds")
    require(kinds == {"Intent": 1, "Completion": 2, "Fence": 3}, "operation_journal: kind enum mismatch")
    bounds = section.get("bounds")
    require(bounds == {"max_records": 4096, "max_reply_bytes": 67108864, "max_single_reply_bytes": 16777216}, "operation_journal: bounds mismatch")
    for name, record, validator in (
        ("intent", intent, validate_operation_record),
        ("completion", completion, validate_operation_record),
        ("fence", fence, validate_operation_record),
    ):
        for case in record.get("tamper", []):
            _expect_tamper_rejected(case, validator, f"operation_journal.{name}")
    return {"intent": parsed_intent, "completion": parsed_completion, "fence": parsed_fence}


def _validate_migration(fixture: dict) -> dict:
    section = _section(fixture, "migration")
    records = section.get("records")
    require(isinstance(records, list) and len(records) >= 3, "migration: records missing")
    states = section.get("states")
    require(states == {"Prepared": 0, "Committed": 1, "Aborted": 2}, "migration: state enum mismatch")
    parsed_by_state = {}
    for record in records:
        require(isinstance(record, dict), "migration: record must be object")
        name = record.get("name")
        require(isinstance(name, str) and name, "migration: record missing name")
        parsed = validate_migration_record(record.get("record_hex", ""), expected={"state": record.get("state"), "migration_id_hex": record.get("migration_id_hex")})
        require(record.get("magic") == MAGICS["migration"], f"migration: {name} magic label")
        request_hex = record.get("live_swap_request_hex")
        require(isinstance(request_hex, str), f"migration: {name} live_swap_request_hex missing")
        request_raw = _decode_hex(f"migration.{name}.live_swap_request_hex", request_hex)
        expected_fp = blake3(b"r9 domstate live swap\x00" + request_raw)
        require(parsed["live_swap_request_fingerprint"] == expected_fp, f"migration: {name} live_swap_request_fingerprint mismatch")
        inputs = record.get("inputs")
        require(isinstance(inputs, dict), f"migration: {name} inputs missing")
        for field, label, parsed_key in (
            ("caller_context_input_hex", "r9 domstate caller ctx\\0", "caller_context_digest"),
            ("fid_stream_input_hex", "r9 domstate fid stream\\0", "fid_stream_state_digest"),
        ):
            raw = _decode_hex(f"migration.{name}.{field}", inputs.get(field, ""))
            require(parsed[parsed_key] == blake3(_label_bytes(label) + raw), f"migration: {name} {parsed_key} mismatch")
        require(record.get("caller_context_digest_hex") == parsed["caller_context_digest"].hex(), f"migration: {name} caller_context_digest_hex mismatch")
        require(record.get("live_swap_request_fingerprint_hex") == parsed["live_swap_request_fingerprint"].hex(), f"migration: {name} fingerprint hex mismatch")
        for case in record.get("tamper", []):
            _expect_tamper_rejected(case, validate_migration_record, f"migration.{name}")
        if "request_tamper" in record:
            req_hex = record["request_tamper"].get("live_swap_request_hex")
            require(isinstance(req_hex, str), f"migration: {name} request_tamper missing request hex")
            raw = _decode_hex(f"migration.{name}.request_tamper.live_swap_request_hex", req_hex)
            require(blake3(b"r9 domstate live swap\x00" + raw) != parsed["live_swap_request_fingerprint"], f"migration: {name} request_tamper unexpectedly matches")
        parsed_by_state[name] = parsed
    require(set(parsed_by_state) >= {"prepared", "committed", "aborted"}, "migration: need prepared, committed, and aborted golden records")
    initiator = section.get("initiator")
    require(isinstance(initiator, dict), "migration: initiator rules missing")
    require(initiator.get("only") == "destination migd", "migration: initiator must be destination migd only")
    invalid = " ".join(str(x).lower() for x in section.get("invalid", []))
    for token in ("source initiation", "anonymous", "mismatched principal", "stale", "wrong cluster", "peer-only"):
        require(token in invalid, f"migration: invalid list missing {token}")
    return parsed_by_state


def _validate_multipath(fixture: dict) -> dict:
    section = _section(fixture, "multipath")
    bits = section.get("bits")
    require(isinstance(bits, list), "multipath: bits missing")
    by_name = {b.get("name"): b for b in bits if isinstance(b, dict)}
    for name, bit, mask in (
        ("FEAT_DATAGRAM_WINDOW", 0, 0x01),
        ("FEAT_SACK_NACK", 1, 0x02),
        ("FEAT_MULTIPATH", 2, 0x04),
        ("FEAT_BURST_FENCED_WRITES", 5, 0x20),
    ):
        require(name in by_name, f"multipath: missing bit {name}")
        require(by_name[name].get("bit") == bit and by_name[name].get("mask") == mask, f"multipath: {name} bit/mask mismatch")
    offer_mask = 0
    for b in bits:
        if isinstance(b, dict) and isinstance(b.get("mask"), int):
            offer_mask |= b["mask"]
    require(offer_mask == 0x27, f"multipath: certified offer bits do not sum to 0x27 (got {offer_mask:#x})")
    require(section.get("certified_offer_mask") == 0x27, "multipath: certified_offer_mask must be 0x27")
    expr = re.sub(r"\s+", " ", str(section.get("offer_expression", ""))).strip()
    require(expr == "FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH", "multipath: offer expression mismatch")
    optional = section.get("operation_journal_bit")
    require(isinstance(optional, dict), "multipath: operation_journal_bit missing")
    require(optional.get("bit") == 6 and optional.get("mask") == 0x40 and optional.get("name") == "FEAT_OPERATION_ID", "multipath: optional journal bit mismatch")
    require("operation journal" in str(optional.get("only_when", "")).lower(), "multipath: journal availability gate missing")
    require(section.get("transport") == "datagram_mesh", "multipath: transport must be datagram_mesh")
    require(section.get("metadata_control") == "single-path", "multipath: Metadata/Control must be single-path")
    require(section.get("tcp_multipath") == "forbidden", "multipath: TCP multipath must be forbidden")
    require(section.get("multiple_outstanding_frames_per_stream") == "forbidden", "multipath: multiple outstanding frames per stream must be forbidden")
    return section


def _validate_live_swap_supersession(fixture: dict) -> None:
    section = _section(fixture, "live_swap_supersession")
    scope = str(section.get("scope", "")).lower()
    require("superseded" in scope and "future" in scope and "d-26" in scope and "transaction only" in scope, "live_swap_supersession: scope marker mismatch")
    statements = section.get("old_statements")
    require(isinstance(statements, list) and statements, "live_swap_supersession: old_statements missing")
    joined = " ".join(json.dumps(x, sort_keys=True) for x in statements).lower()
    for token in ("live_swap", "rejected", "unticketed", "od-14", "superseded", "d-26"):
        require(token in joined, f"live_swap_supersession: missing {token}")
    notes = section.get("notes")
    require(isinstance(notes, list), "live_swap_supersession: notes missing")
    note_text = " ".join(str(x).lower() for x in notes)
    for token in ("unticketed", "remains rejected", "plain detached rebind", "not live_swap", "old execution records remain factual"):
        require(token in note_text, f"live_swap_supersession: notes missing {token}")


def validate_fixture(fixture: dict) -> list[str]:
    errors: list[str] = []
    try:
        _check_no_secret_keys(fixture)
        require(fixture.get("contract") == "d17-d31-contract-v1", "fixture.contract mismatch")
        require(fixture.get("revision") == 1, "fixture.revision mismatch")
        require(fixture.get("frozen") == "2026-12-31", "fixture.frozen mismatch")
        constants = _section(fixture, "constants")
        for key, expected in EXPECTED_CONSTANTS.items():
            require(constants.get(key) == expected, f"constants.{key}: expected {expected}, got {constants.get(key)!r}")
        _validate_operation_id_section(fixture)
        _validate_classification(fixture)
        fingerprints = _validate_fingerprints(fixture)
        _validate_compound(fixture)
        membership = _validate_membership(fixture)
        _validate_raft(fixture, membership)
        _validate_lease(fixture)
        _validate_session(fixture)
        _validate_operation_journal(fixture, fingerprints)
        _validate_migration(fixture)
        _validate_multipath(fixture)
        _validate_live_swap_supersession(fixture)
    except ContractError as exc:
        errors.append(str(exc))
    except (KeyError, TypeError, ValueError, json.JSONDecodeError) as exc:
        errors.append(f"malformed fixture: {exc}")
    return errors


def load_fixture(path: Path = FIXTURE) -> dict:
    require(path.is_file(), f"missing fixture {path}")
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        raise ContractError(f"invalid fixture JSON: {exc}") from exc
    require(isinstance(value, dict), "fixture must be a JSON object")
    return value


# --- language rejection (negation-aware) ---


_NEGATION_RE = re.compile(
    r"\b(?:no\b(?!-)|not|never|none|without|forbid|forbids|forbidden|reject|rejects|rejected|"
    r"refuse|refuses|refused|disallow|disallows|disallowed|absent|prohibit|prohibits|"
    r"must not|cannot|can't|does not|do not|isn't|aren't|will not|won't|shall not|"
    r"eliminated|eliminate|forgoes|forgo)\b",
    re.IGNORECASE,
)

_FORBIDDEN_PATTERNS = [
    (
        "affirmative dynamic membership",
        re.compile(r"\b(?:supports?|enables?|allows?|provides?|implements?|offers?|uses?|adds?)\b[^.!?\n]{0,60}\bdynamic membership\b", re.IGNORECASE),
    ),
    (
        "affirmative dynamic membership",
        re.compile(r"\bdynamic membership\b[^.!?\n]{0,40}\b(?:is|are)\s+(?:supported|enabled|allowed|available|implemented)\b", re.IGNORECASE),
    ),
    (
        "dynamic membership command",
        re.compile(r"\b(?:AddServer|RemoveServer|ChangeMembership)\b", re.IGNORECASE),
    ),
    (
        "affirmative joint consensus",
        re.compile(r"\b(?:uses?|supports?|enables?|implements?|requires?)\b[^.!?\n]{0,40}\bjoint consensus\b", re.IGNORECASE),
    ),
    (
        "joint consensus",
        re.compile(r"\bjoint consensus\b", re.IGNORECASE),
    ),
    (
        "affirmative learner promotion",
        re.compile(r"\b(?:allows?|supports?|enables?|implements?|promotes?)\b[^.!?\n]{0,40}\blearner(?:s)?\b[^.!?\n]{0,20}\bpromotion\b", re.IGNORECASE),
    ),
    (
        "learner promotion",
        re.compile(r"\blearner promotion\b", re.IGNORECASE),
    ),
    (
        "runtime endpoint rewrite",
        re.compile(r"\bruntime endpoint rewrite\b", re.IGNORECASE),
    ),
    (
        "false fsync success",
        re.compile(r"\b(?:fsync|sync_all|datasync|sync_data)\b[^.!?\n]{0,80}\b(?:returns?|yields?|reports?)\s+`?Ok\(\s*\(\s*\)\s*\)`?", re.IGNORECASE),
    ),
    (
        "false fsync success",
        re.compile(r"\breturns?\s+`?Ok\(\s*\(\s*\)\s*\)`?[^.!?\n]{0,60}\b(?:fsync|datasync)\b", re.IGNORECASE),
    ),
    (
        "false no-op fsync",
        re.compile(r"\b(?:fsync|sync_all|datasync|sync_data)\b[^.!?\n]{0,40}\bno[- ]?op\b", re.IGNORECASE),
    ),
    (
        "false rename durability",
        re.compile(r"\brename\b[^.!?\n]{0,80}\b(?:impl(?:y|ies)|guarantees?|ensures?|provides?)\b[^.!?\n]{0,50}\bdurab(?:e|ility|ly)\b", re.IGNORECASE),
    ),
]


def _segments(text: str):
    for line_no, line in enumerate(text.splitlines(), 1):
        start = 0
        for match in re.finditer(r"[.!?](?:\s+|$)", line):
            end = match.start()
            if end > start:
                yield line_no, line[start:end]
            start = match.end()
        if start < len(line):
            yield line_no, line[start:]


def check_forbidden_language(text: str) -> list[tuple[int, str]]:
    findings: list[tuple[int, str]] = []
    for line_no, segment in _segments(text):
        for label, pattern in _FORBIDDEN_PATTERNS:
            for match in pattern.finditer(segment):
                prefix = segment[: match.start()]
                if _NEGATION_RE.search(prefix) or _NEGATION_RE.search(match.group(0)):
                    continue
                findings.append((line_no, f"{label}: {match.group(0).strip()!r}"))
                break
    return findings


# --- matrix and document anchors ---


def parse_plan_matrix(plan_text: str) -> list[dict]:
    match = re.search(r"## Named Verification Matrix\n\n(.*?)\n\n## ", plan_text, re.S)
    require(match is not None, "plan: Named Verification Matrix table not found")
    rows = []
    for line in match.group(1).splitlines():
        if not line.startswith("|"):
            continue
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if len(cells) < 4 or cells[0] == "Stable test/check name" or set(cells[0]) <= {"-", ":"}:
            continue
        if cells[0].startswith("`"):
            cells[0] = cells[0].strip("`")
        rows.append({"name": cells[0], "owner": cells[1], "venue": cells[2], "assertion": cells[3]})
    require(rows, "plan: matrix rows empty")
    return rows


def _clean_cell(cell: str) -> str:
    value = cell.strip()
    if value.startswith("`") and value.endswith("`") and len(value) >= 2:
        value = value[1:-1]
    return value


def check_matrix_rows(expected_rows: list[dict], text: str) -> list[str]:
    errors: list[str] = []
    lines = text.splitlines()
    for row in expected_rows:
        name = row["name"]
        occurrences = [i for i, line in enumerate(lines) if re.search(rf"(?<![A-Za-z0-9_]){re.escape(name)}(?![A-Za-z0-9_])", line)]
        if len(occurrences) == 0:
            errors.append(f"matrix row missing: {name}")
            continue
        if len(occurrences) > 1:
            errors.append(f"matrix row duplicated {len(occurrences)} times: {name}")
            continue
        line = lines[occurrences[0]]
        if not line.lstrip().startswith("|"):
            errors.append(f"matrix row not in table: {name}")
            continue
        cells = [_clean_cell(c) for c in line.strip().strip("|").split("|")]
        if len(cells) < 5:
            errors.append(f"matrix row missing columns (owner/venue/fault/assertion): {name}")
            continue
        if cells[0] != name:
            errors.append(f"matrix row first cell mismatch: {name}")
            continue
        if cells[1] != row["owner"]:
            errors.append(f"matrix row owner mismatch: {name}: {cells[1]!r} != {row['owner']!r}")
        if cells[2] != row["venue"]:
            errors.append(f"matrix row venue mismatch: {name}: {cells[2]!r} != {row['venue']!r}")
        if not cells[3] or cells[3].lower() in ("-", "none", "n/a"):
            errors.append(f"matrix row missing fault-injection point: {name}")
        if cells[4] != row["assertion"]:
            errors.append(f"matrix row assertion mismatch: {name}: {cells[4]!r} != {row['assertion']!r}")
    return errors


def _norm_prose(text: str) -> str:
    text = re.sub(r"[*`]", "", text)
    return re.sub(r"\s+", " ", text).lower()


def _require_literal(text: str, literal: str, desc: str, errors: list[str], path: str) -> None:
    if literal not in text:
        errors.append(f"{path}: missing anchor ({desc}): expected literal {literal!r}")


def _require_regex(text: str, pattern: str, desc: str, errors: list[str], path: str, flags: int = 0) -> None:
    if re.search(pattern, text, flags) is None:
        errors.append(f"{path}: missing anchor ({desc}): no match for /{pattern}/")


INTERNAL_LITERALS = [
    ("R9DSMBR magic", MAGICS["membership"]),
    ("R9DSHARD magic", MAGICS["hard_state"]),
    ("R9DSLOG magic", MAGICS["log"]),
    ("R9DSSNP magic", MAGICS["snapshot"]),
    ("R9DSLES magic", MAGICS["lease"]),
    ("R9DSSES magic", MAGICS["session"]),
    ("R9DSOPR magic", MAGICS["operation"]),
    ("R9DSMIG magic", MAGICS["migration"]),
    ("service scope prefix", "svc://domstate/"),
    ("discovery res_class", "res_class"),
    ("discovery res_instance", "res_instance"),
    ("follower refusal", "NoQuorum"),
    ("leader hint", "NotLeader"),
    ("membership signature domain", "r9 domstate membership\\0"),
    ("membership config domain", "r9 domstate config\\0"),
    ("AllowanceAcquire command", "AllowanceAcquire"),
    ("AllowanceRenew command", "AllowanceRenew"),
    ("AllowanceReturn command", "AllowanceReturn"),
    ("MeterSnapshot command", "MeterSnapshot"),
    ("DetachedPut command", "DetachedPut"),
    ("DetachedAdopt command", "DetachedAdopt"),
    ("DetachedExpire command", "DetachedExpire"),
    ("OperationBackup command", "OperationBackup"),
    ("OperationWaitHighWater command", "OperationWaitHighWater"),
    ("MigrationPrepare command", "MigrationPrepare"),
    ("MigrationCommit command", "MigrationCommit"),
    ("MigrationAbort command", "MigrationAbort"),
    ("reconcile NotApplied", "NotApplied"),
    ("reconcile Applied", "Applied"),
    ("reconcile RetryLater", "RetryLater"),
    ("certified multipath offer", "FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH"),
    ("certified offer mask", "0x27"),
    ("optional journal feature", "0x40"),
    ("datagram transport", "datagram_mesh"),
    ("LIVE_SWAP", "LIVE_SWAP"),
    ("ticketed migration", "ticketed"),
    ("RBAC link", "rbac-and-quotas.md"),
    ("protocol link", "../protocols/9p2000-aead.md"),
    ("migration link", "../architecture/live-process-migration.md"),
]

INTERNAL_REGEXES = [
    ("membership config digest formula", r"BLAKE3\([^\n]{0,40}r9 domstate config\\0[^\n]{0,40}\|\|[^\n]{0,30}canonical_tbs", 0),
    ("membership signature label", r"r9 domstate membership\\0", 0),
    ("signed input bound 4096", r"4[,_]?096", 0),
    ("detached 300,000 ms", r"300[,_]?000\s*ms", re.I),
    ("lease 30 s TTL", r"(?:30[,_]?000\s*ms|\b30\s*s\b)", re.I),
    ("renew 10 s", r"(?:10[,_]?000\s*ms|\b10\s*s\b|\b10\s*seconds\b)", re.I),
    ("quarantine 90 s", r"(?:90[,_]?000\s*ms|\b90\s*s\b|\b90\s*seconds\b)", re.I),
    ("checkpoint 5 s", r"(?:5[,_]?000\s*ms|\b5\s*s\b|\b5\s*seconds\b)", re.I),
    ("clock skew 2000 ms", r"2[,_]?000\s*ms", re.I),
    ("raft heartbeat 50 ms", r"\b50\s*ms\b", re.I),
    ("election timeout 300..=600", r"300\s*(?:\.\.=?|to|-)\s*600\s*ms?", re.I),
    ("three voters", r"(?:3\s+voters|three\s+voters|3\s*static\s+voters)", re.I),
    ("quorum two", r"quorum\s+(?:of\s+)?(?:2|two)", re.I),
    ("compaction 1024 entries", r"1[,_]?024\s+(?:new\s+)?entries", re.I),
    ("compaction 1 MiB", r"1\s*MiB", re.I),
    ("backup batch 64 records", r"64\s+records", re.I),
    ("backup batch 256 KiB", r"256\s*KiB", re.I),
    ("backup batch 50 ms", r"\b50\s*ms\b", re.I),
    ("operation records 4096", r"4[,_]?096\s+(?:operation\s+)?records", re.I),
    ("reply bytes 64 MiB", r"64\s*MiB", re.I),
    ("single reply 16 MiB", r"16\s*MiB", re.I),
    ("service retained 65536", r"65[,_]?536", re.I),
    ("anonymous children 0..=31", r"0\s*\.\.?=\s*31", re.I),
    ("detached sessions 32", r"\b32\b", re.I),
    ("durability fsync/sync_all", r"fsync|sync_all", 0),
    ("durability datasync/sync_data", r"datasync|sync_data", 0),
    ("ErrorKind::Unsupported", r"ErrorKind::Unsupported", 0),
    ("Tsync barrier", r"\bTsync\b", 0),
    ("raw #S durability", r"#S", 0),
    ("FLUSH/FUA", r"FLUSH/FUA|FLUSH|FUA", 0),
    ("atomic replace order", r"(?:tmp|temp(?:\s+file)?)\s*->\s*temp barrier\s*->\s*rename\s*->\s*parent", re.I),
    ("WAL barrier order", r"intent barrier\s*->\s*effect\s*->\s*reply barrier\s*->\s*response", re.I),
    ("Raft vote barrier", r"vote/term barrier before vote", re.I),
    ("snapshot rename barrier", r"snapshot data barrier[^\n]{0,40}atomic rename[^\n]{0,40}parent barrier", re.I),
    ("static no dynamic membership", r"\bno dynamic membership\b", re.I),
    ("static no joint consensus", r"\bno joint consensus\b", re.I),
    ("no learner promotion", r"\bno learner promotion\b", re.I),
    ("no runtime endpoint rewrite", r"\bno runtime endpoint rewrite\b", re.I),
    ("no automatic wiped-replica restart", r"\bno automatic wiped-replica restart\b|\bno automatic restart of a wiped replica\b", re.I),
    ("wiped replica never empty voter", r"wiped/corrupt replica[^\n]{0,80}never rejoins as an empty voter|wiped[^\n]{0,80}cannot restart as an empty voter", re.I),
    ("bootstrap permit", r"signed bootstrap permit", re.I),
    ("offline replacement stop all voters", r"stop all voters", re.I),
    ("higher sequence replacement", r"higher-sequence", re.I),
    ("NotLeader fields", r"NotLeader\s*\{[^\n]{0,120}current_term", re.S),
    ("append durable before ack", r"append[^\n]{0,80}durable[^\n]{0,80}before[^\n]{0,80}AppendEntries", re.I),
    ("current-term entries commit candidates", r"only current-term entries become commit[^\n]{0,40}candidates", re.I),
    ("commit index durable before apply", r"commit-index[^\n]{0,60}(?:before|precedes)[^\n]{0,40}apply", re.I),
    ("client success after quorum durability and local apply", r"quorum durability[^\n]{0,80}local apply", re.I),
    ("mandatory current-term no-op", r"current-term no-op[^\n]{0,80}before[^\n]{0,60}serv(?:es|ing|e)|mandatory[^\n]{0,30}current-term no-op", re.I),
    ("service request dedup boundary", r"ServiceRequestId[^\n]{0,120}deduplicat|deduplicat[^\n]{0,120}state-machine boundary", re.I),
    ("service retain per node incarnation", r"65[,_]?536[^\n]{0,120}64\s*MiB", re.I),
    ("refuse before effect on exhaustion", r"exhaustion[^\n]{0,100}before effect|refuse[^\n]{0,80}before effect", re.I),
    ("never silently evict", r"never silently evict", re.I),
    ("lease states", r"Active=0[^\n]{0,40}Renewing=1[^\n]{0,40}Returning=2[^\n]{0,40}Expired=3[^\n]{0,40}Revoked=4", re.S),
    ("one outstanding lease per owner per node", r"one outstanding lease per owner per serving node", re.I),
    ("new incarnation blocked", r"new incarnation[^\n]{0,80}cannot acquire", re.I),
    ("terminal never active", r"terminal[^\n]{0,80}never[^\n]{0,60}Active", re.I),
    ("FID headroom open-FID count", r"FID[^\n]{0,30}headroom[^\n]{0,80}open-FID", re.I),
    ("open-FID count survives expiry/detach", r"open-FID count[^\n]{0,80}(?:expiry|detach)", re.I),
    ("policy narrowing blocks new opens", r"policy narrowing[^\n]{0,80}blocks new opens", re.I),
    ("detached absolute times", r"detached_at_unix_ms[^\n]{0,80}expires_at_unix_ms", re.I),
    ("detached service generation", r"detached_at_service_generation", 0),
    ("backwards clock fail closed", r"backwards[^\n]{0,80}fail[^\n]{0,30}closed", re.I),
    ("forbidden serialized fields", r"raw monotonic timestamps", re.I),
    ("same-node restart local copy", r"same-node restart[^\n]{0,120}local", re.I),
    ("cross-node quorum adoption", r"cross-node adoption[^\n]{0,120}quorum", re.I),
    ("lost local journal fails closed", r"local journal[^\n]{0,100}lost[^\n]{0,80}fails? closed|lost local journal[^\n]{0,100}fails? closed", re.I),
    ("compaction retains live-session replies", r"compaction[^\n]{0,80}retains?[^\n]{0,60}live-session replies|Snapshot compaction retains every reply whose session is live", re.I),
    ("journal kinds", r"Intent=1[^\n]{0,40}Completion=2[^\n]{0,40}Fence=3", re.S),
    ("unresolved intents never retired", r"unresolved intents?[^\n]{0,80}never[^\n]{0,60}(?:retired|collected)", re.I),
    ("ORCLOSE unresolved never expired", r"ORCLOSE[^\n]{0,100}never expired[^\n]{0,80}unresolved", re.I),
    ("two ordered barriers", r"intent barrier[^\n]{0,80}effect[^\n]{0,120}semantic-reply barrier", re.I),
    ("reconcile signature", r"reconcile\(intent\)\s*->\s*NotApplied\s*\|\s*Applied\(semantic_reply\)\s*\|\s*RetryLater", re.S),
    ("no content comparison", r"content (?:comparison|equality)[^\n]{0,80}not (?:proof|a proof)", re.I),
    ("completion failure fences", r"completion failure[^\n]{0,100}fences?[^\n]{0,40}(?:session|export)", re.I),
    ("migration initiator destination migd", r"only destination migd|destination migd only|initiator[^\n]{0,60}destination migd", re.I),
    ("same full principal", r"same full (?:user )?principal", re.I),
    ("fresh node credentials", r"fresh[^\n]{0,40}node credentials", re.I),
    ("exact service scope WRITE", r"WRITE on the exact service scope", re.I),
    ("Prepare quorum-committed", r"Prepare[^\n]{0,120}quorum-committed", re.I),
    ("source proof minting", r"source proof minting", re.I),
    ("Commit atomically changes owner", r"Commit[^\n]{0,120}owner[^\n]{0,120}used-FID accounting", re.I),
    ("fences old source", r"fences?[^\n]{0,40}old source", re.I),
    ("preserves lease generations", r"preserv(?:es|ing)[^\n]{0,40}lease generations", re.I),
    ("no unrelated revokes", r"no unrelated (?:lease )?revokes?", re.I),
    ("retries return stored result", r"retr(?:y|ies)[^\n]{0,80}stored result", re.I),
    ("abort destination-only", r"Abort[^\n]{0,80}destination-only", re.I),
    ("abort source rollback/thaw", r"rollback/thaw", re.I),
    ("unticketed rejected", r"unticketed[^\n]{0,120}rejected", re.I),
    ("plain rebind not LIVE_SWAP", r"plain detached rebind is not LIVE_SWAP|plain rebind is not LIVE_SWAP", re.I),
    ("durability unsupported never success", r"unsupported[^\n]{0,80}never success", re.I),
    ("datasync at least data", r"datasync[^\n]{0,80}at least[^\n]{0,40}data", re.I),
    ("mounted Tsync completed", r"mounted[^\n]{0,60}Tsync", re.I),
    ("raw #S prove", r"raw #S[^\n]{0,100}(?:proven|proof)", re.I),
    ("atomic replace tmp temp barrier rename parent", r"write temp\s*->\s*temp barrier\s*->\s*rename\s*->\s*parent-directory barrier", re.I),
    ("raft snapshot barrier order", r"snapshot data barrier\s*->\s*atomic rename\s*->\s*parent barrier[^\n]{0,80}covered-log compaction", re.I),
    ("torn uncommitted never committed", r"torn[^\n]{0,60}uncommitted[^\n]{0,60}never[^\n]{0,40}committed", re.I),
    ("skipped venue never pass", r"skipped[^\n]{0,80}never[^\n]{0,20}pass", re.I),
]


def check_internal_documents(root: Path = ROOT) -> list[str]:
    errors: list[str] = []
    fixture_path = root / "docs" / "protocols" / "fixtures" / "d17-d31-contract-v1.json"
    domstate_path = root / "docs" / "mesh" / "domstate.md"
    plan_path = root / ".planning" / "phases" / "06-guide-phase-4-distributed-9p-extensions-and-service-discovery" / "06-16-PLAN.md"
    if not fixture_path.is_file():
        errors.append(f"{fixture_path.relative_to(root)}: missing fixture")
    else:
        try:
            fixture = load_fixture(fixture_path)
            for error in validate_fixture(fixture):
                errors.append(f"{fixture_path.relative_to(root)}: fixture: {error}")
        except ContractError as exc:
            errors.append(f"{fixture_path.relative_to(root)}: fixture: {exc}")
    if not domstate_path.is_file():
        errors.append(f"{domstate_path.relative_to(root)}: missing document")
        return errors
    dom_text = domstate_path.read_text(encoding="utf-8")
    rel = str(domstate_path.relative_to(root))
    for desc, literal in INTERNAL_LITERALS:
        _require_literal(dom_text, literal, desc, errors, rel)
    for desc, pattern, flags in INTERNAL_REGEXES:
        _require_regex(dom_text, pattern, desc, errors, rel, flags)
    for line_no, message in check_forbidden_language(dom_text):
        errors.append(f"{rel}:{line_no}: forbidden language: {message}")
    if plan_path.is_file():
        try:
            expected_rows = parse_plan_matrix(plan_path.read_text(encoding="utf-8"))
            for error in check_matrix_rows(expected_rows, dom_text):
                errors.append(f"{rel}: {error}")
        except ContractError as exc:
            errors.append(f"{plan_path.relative_to(root)}: {exc}")
    else:
        errors.append(f"{plan_path.relative_to(root)}: missing plan")
    return errors


def _normalize_whitespace(text: str) -> str:
    return re.sub(r"\s+", " ", text)


def _check_prose_phrase(text: str, phrase: str, desc: str, errors: list[str], path: str) -> None:
    normalized = _norm_prose(text)
    if phrase.lower() not in normalized:
        errors.append(f"{path}: missing anchor ({desc}): expected phrase {phrase!r}")


def _check_sentence_negation(text: str, first: str, second: str, desc: str, errors: list[str], path: str) -> None:
    normalized = _norm_prose(text)
    for sentence in re.split(r"(?<=[.!?])\s+", normalized):
        if first.lower() in sentence and second.lower() in sentence and _NEGATION_RE.search(sentence):
            return
    errors.append(f"{path}: missing anchor ({desc}): expected negated statement containing {first!r} and {second!r}")


def _check_live_swap_statement_lines(text: str, path: str, errors: list[str]) -> None:
    lines = text.splitlines()
    for i, line in enumerate(lines):
        if "LIVE_SWAP" not in line or not re.search(r"reject", line, re.I):
            continue
        window = "\n".join(lines[max(0, i - 4) : min(len(lines), i + 5)])
        if re.search(r"ticket|superseded|D-26", window, re.I) is None:
            errors.append(f"{path}:{i + 1}: unmarked LIVE_SWAP rejection statement (needs ticketed/unticketed or superseded D-26 context)")


def check_external_anchors(root: Path = ROOT) -> list[str]:
    errors: list[str] = []

    def read(rel: str) -> str | None:
        path = root / rel
        if not path.is_file():
            errors.append(f"{rel}: missing file")
            return None
        return path.read_text(encoding="utf-8")

    def lit(text: str, literal: str, desc: str, rel: str) -> None:
        _require_literal(text, literal, desc, errors, rel)

    def rx(text: str, pattern: str, desc: str, rel: str, flags: int = 0) -> None:
        _require_regex(text, pattern, desc, errors, rel, flags)

    rel = "docs/protocols/9p2000-aead.md"
    text = read(rel)
    if text is not None:
        lit(text, "EXT_OPERATION_ID", "extension name", rel)
        rx(text, r"\bbit\s+11\b|0x0?800|1\s*<<\s*11", "extension bit 11", rel, re.I)
        rx(text, r"24(?:-|\s+)byte", "24-byte record", rel, re.I)
        lit(text, "FEAT_OPERATION_ID", "feature name", rel)
        rx(text, r"\bbit\s+6\b|1\s*<<\s*6", "feature bit 6", rel, re.I)
        lit(text, "0x40", "feature mask 0x40", rel)
        rx(text, r"r9 aead op fingerprint\\0", "fingerprint label", rel)
        lit(text, "operation id required", "required error", rel)
        lit(text, "operation id unsupported", "unsupported error", rel)
        lit(text, "operation id conflict", "conflict error", rel)
        lit(text, "operation journal full", "journal full error", rel)
        rx(text, r"Rcompound\.status[^\n]{0,160}122|122[^\n]{0,80}Rcompound\.status", "Rcompound.status = 122", rel, re.I | re.S)
        lit(text, "COMPOUND_EQUOTA", "COMPOUND_EQUOTA", rel)
        lit(text, "EDQUOT", "EDQUOT", rel)
        lit(text, "NotApplied", "NotApplied", rel)
        lit(text, "Applied", "Applied", rel)
        lit(text, "RetryLater", "RetryLater", rel)
        rx(text, r"4[,_]?096", "4,096 retention", rel)
        rx(text, r"64\s*MiB", "64 MiB", rel, re.I)
        rx(text, r"16\s*MiB", "16 MiB", rel, re.I)
        lit(text, "0x27", "certified offer 0x27", rel)
        rx(text, r"FEAT_BURST_FENCED_WRITES\s*\|\s*FEAT_DATAGRAM_WINDOW\s*\|\s*FEAT_SACK_NACK\s*\|\s*FEAT_MULTIPATH", "certified offer expression", rel)
        lit(text, "datagram_mesh", "datagram_mesh", rel)
        lit(text, "domstate", "domstate", rel)
        rx(text, r"\]\(\.\./mesh/domstate\.md(?:#[^)]*)?\)", "link to ../mesh/domstate.md", rel)
        for line_no, message in check_forbidden_language(text):
            errors.append(f"{rel}:{line_no}: forbidden language: {message}")

    rel = "docs/mesh/rbac-and-quotas.md"
    text = read(rel)
    if text is not None:
        normalized = _norm_prose(text)
        if re.search(r"domain[- ]allowance", normalized) is None:
            errors.append(f"{rel}: missing anchor (domain allowance): expected 'domain allowance'")
        for literal, desc in (
            ("DomainQuotaClient", "DomainQuotaClient"),
            ("FID headroom", "FID headroom"),
            ("ELASTIC_BORROW", "ELASTIC_BORROW"),
            ("DENY_BULK_ON_CONGESTION", "DENY_BULK_ON_CONGESTION"),
            ("RateRingSnapshot", "RateRingSnapshot"),
            ("set_quota_scales", "set_quota_scales"),
            ("set_rbac_policy", "set_rbac_policy"),
            ("domstate", "domstate"),
        ):
            if literal == "FID headroom":
                if not re.search(r"fid[- ]headroom", normalized):
                    errors.append(f"{rel}: missing anchor (FID headroom): expected 'FID headroom'")
            else:
                lit(text, literal, desc, rel)
        if re.search(r"one outstanding lease per owner,? per serving node", normalized) is None:
            errors.append(f"{rel}: missing anchor (one outstanding lease per owner per serving node)")
        rx(text, r"open[- ]FID", "open-FID", rel, re.I)
        if re.search(r"crash[- ]liability", normalized) is None:
            errors.append(f"{rel}: missing anchor (crash liability): expected 'crash liability'")
        rx(text, r"0\s*\.\.?=\s*31", "anonymous children 0..=31", rel)

    rel = "docs/r9-mesh-service-discovery.md"
    text = read(rel)
    if text is not None:
        lit(text, "domstate", "domstate", rel)
        if re.search(r"res_class.{0,150}domstate", _norm_prose(text)) is None:
            errors.append(f"{rel}: missing anchor (res_class domstate)")
        lit(text, "cluster_id", "cluster_id", rel)
        lit(text, "svc://domstate/", "svc://domstate/", rel)
        _check_sentence_negation(text, "membership", "quorum", "discovery supplies endpoints only, not membership/quorum", errors, rel)
        if re.search(r"endpoints?[- ]only|only\s+endpoints", _norm_prose(text)) is None:
            errors.append(f"{rel}: missing anchor (endpoints only): expected phrase 'endpoints only' or equivalent")
        rx(text, r"persist\w*[^.]{0,160}endpoint|endpoint\w*[^.]{0,160}persist", "persisted endpoints", rel, re.I)
        rx(text, r"30[^\n]{0,60}330", "30/330 beacon lifecycle", rel)

    rel = "docs/architecture/live-process-migration.md"
    text = read(rel)
    if text is not None:
        lit(text, "domstate", "domstate", rel)
        lit(text, "MigrationPrepare", "MigrationPrepare", rel)
        rx(text, r"\bticketed\b", "ticketed", rel, re.I)
        rx(text, r"source fencing|fence(?:s|d|ing)?\s+(?:the\s+)?(?:old\s+)?source|old source[^.]{0,50}fenc", "source fencing", rel, re.I)
        rx(text, r"(?:no|without|zero)\s+unrelated\s+lease\s+revok|(?:no|without|zero)[^.]{0,60}unrelated[^.]{0,40}revok", "no unrelated lease revokes", rel, re.I)
        lit(text, "LIVE_SWAP", "LIVE_SWAP", rel)

    rel = "docs/architecture/security.md"
    text = read(rel)
    if text is not None:
        lit(text, "domstate", "domstate", rel)
        lit(text, "EXT_OPERATION_ID", "EXT_OPERATION_ID", rel)
        lit(text, "FEAT_MULTIPATH", "FEAT_MULTIPATH", rel)
        rx(text, r"LIVE_SWAP[^.]{0,240}ticket|ticket[^.]{0,240}LIVE_SWAP", "LIVE_SWAP ticketed", rel, re.I)

    rel = "docs/reference/decisions.md"
    text = read(rel)
    if text is not None:
        lit(text, "2026-12-31", "dated decision 2026-12-31", rel)
        for literal, desc in (
            ("domstate", "domstate"),
            ("EXT_OPERATION_ID", "EXT_OPERATION_ID"),
            ("FEAT_OPERATION_ID", "FEAT_OPERATION_ID"),
            ("COMPOUND_EQUOTA", "COMPOUND_EQUOTA"),
        ):
            lit(text, literal, desc, rel)
        _check_prose_phrase(text, "reconcile", "reconcile terms", errors, rel)

    rel = "docs/reference/glossary.md"
    text = read(rel)
    if text is not None:
        for literal, desc in (
            ("domstate", "domstate"),
            ("EXT_OPERATION_ID", "EXT_OPERATION_ID"),
            ("FEAT_OPERATION_ID", "FEAT_OPERATION_ID"),
            ("COMPOUND_EQUOTA", "COMPOUND_EQUOTA"),
        ):
            lit(text, literal, desc, rel)
        _check_prose_phrase(text, "reconcile", "reconcile terms", errors, rel)

    rel = ".planning/CANONICAL-MESH-RBAC-CONTRACT.md"
    text = read(rel)
    if text is not None:
        lit(text, "domstate", "domstate", rel)
        rx(text, r"LIVE_SWAP[^.]{0,240}ticket|ticket[^.]{0,240}LIVE_SWAP", "ticketed LIVE_SWAP", rel, re.I)
        _check_live_swap_statement_lines(text, rel, errors)
        _check_prose_phrase(text, "unticketed", "unticketed rejected", errors, rel)

    rel = ".planning/CANONICAL-EXPORT-REXEC-FULL-PARITY-PLAN.md"
    text = read(rel)
    if text is not None:
        lit(text, "OD-14", "OD-14", rel)
        lines = text.splitlines()
        od14_ok = False
        for i, line in enumerate(lines):
            if "OD-14" in line:
                window = "\n".join(lines[max(0, i - 5) : min(len(lines), i + 6)])
                if re.search(r"superseded", window, re.I) and re.search(r"D-26", window):
                    od14_ok = True
                    break
        if not od14_ok:
            errors.append(f"{rel}: missing anchor (superseded D-26 marker near OD-14)")
        rx(text, r"superseded", "superseded marker", rel, re.I)
        rx(text, r"superseded[^\n]{0,120}D-26[^\n]{0,120}transaction|D-26[^\n]{0,120}superseded[^\n]{0,120}transaction", "superseded-for-future-D-26-transaction-only marker", rel, re.I | re.S)
        _check_live_swap_statement_lines(text, rel, errors)
        _check_prose_phrase(text, "unticketed", "unticketed rejection", errors, rel)
        _check_prose_phrase(text, "rejected", "unticketed rejected", errors, rel)

    rel = ".planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-D17-D27-PLAN.md"
    text = read(rel)
    if text is not None:
        lit(text, "docs/protocols/fixtures/d17-d31-contract-v1.json", "fixture reference", rel)
        _check_prose_phrase(text, "frozen", "frozen note", errors, rel)

    return errors


def _digest_file(path: Path) -> str:
    if not path.is_file():
        return "missing"
    return hashlib.sha256(path.read_bytes()).hexdigest()


def contract_digest(root: Path = ROOT) -> dict:
    fixture = root / "docs" / "protocols" / "fixtures" / "d17-d31-contract-v1.json"
    checker = Path(__file__).resolve()
    checker_bytes = checker.read_bytes() if checker.is_file() else b""
    fixture_bytes = fixture.read_bytes() if fixture.is_file() else b""
    return {
        "checker_sha256": hashlib.sha256(checker_bytes).hexdigest(),
        "fixture_sha256": hashlib.sha256(fixture_bytes).hexdigest() if fixture.is_file() else "missing",
        "contract_digest_sha256": hashlib.sha256(checker_bytes + fixture_bytes).hexdigest(),
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Validate the frozen D-17..D-31 contract and anchors")
    parser.add_argument("--root", type=Path, default=ROOT, help="repository root")
    args = parser.parse_args(argv)
    root: Path = args.root.resolve()
    digest = contract_digest(root)
    errors: list[str] = []
    fixture_path = root / "docs" / "protocols" / "fixtures" / "d17-d31-contract-v1.json"
    if not fixture_path.is_file():
        errors.append(f"{fixture_path.relative_to(root)}: missing fixture")
    else:
        try:
            fixture = load_fixture(fixture_path)
            errors.extend(f"{fixture_path.relative_to(root)}: fixture: {error}" for error in validate_fixture(fixture))
        except ContractError as exc:
            errors.append(f"{fixture_path.relative_to(root)}: fixture: {exc}")
    errors.extend(check_internal_documents(root))
    errors.extend(check_external_anchors(root))
    seen = set()
    unique_errors = []
    for error in errors:
        if error not in seen:
            seen.add(error)
            unique_errors.append(error)
    for line in (
        f"checker_sha256={digest['checker_sha256']}",
        f"fixture_sha256={digest['fixture_sha256']}",
        f"contract_digest_sha256={digest['contract_digest_sha256']}",
    ):
        print(line)
    if unique_errors:
        for error in unique_errors:
            print(f"error: {error}", file=sys.stderr)
        print(f"d17 contract check: {len(unique_errors)} error(s)", file=sys.stderr)
        return 1
    print(f"d17 contract check: clean ({len(parse_plan_matrix((root / '.planning' / 'phases' / '06-guide-phase-4-distributed-9p-extensions-and-service-discovery' / '06-16-PLAN.md').read_text(encoding='utf-8'))) if (root / '.planning' / 'phases' / '06-guide-phase-4-distributed-9p-extensions-and-service-discovery' / '06-16-PLAN.md').is_file() else 0} matrix rows)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
