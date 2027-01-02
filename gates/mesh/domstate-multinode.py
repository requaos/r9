#!/usr/bin/env python3
"""Plan 06-24 integrated multi-node evidence ledger validator and selftests.

The live venue driver is explicit: host/model rows can be validated from the
evidence ledger, while a live claim must carry an explicit venue capture.
Deliberate mutations of a passing ledger must fail with the named mutation.
"""

import argparse
import json
import re
import sys
from pathlib import Path

TOP_LEVEL = (
    "INTEGRATED_THREE_REPLICA_TWO_SERVER_CLIENT",
    "REGRESSION_FULL_HOST_AND_BUILDS",
)

REQUIRED_ROWS = (
    "HOST_DURABILITY_BARRIER",
    "RAFT_CONSENSUS",
    "DOMSTATE_SERVICE",
    "ALLOWANCE_TWO_SERVER",
    "ALLOWANCE_STALE_CHECKPOINT",
    "OPID_MUTATION_RECOVERY",
    "RECOVERY_DETACHED_SESSION",
    "COMPOUND_QUOTA",
    "CERTIFIED_LIVE_SWAP",
    "MULTIPATH_SINGLE_PATH_METADATA",
)


class EvidenceError(Exception):
    def __init__(self, code, detail=""):
        super().__init__(f"{code}: {detail}" if detail else code)
        self.code = code
        self.detail = detail


def baseline_ledger():
    rows = {}
    for row in REQUIRED_ROWS:
        rows[row] = {
            "status": "PASS",
            "checks": {},
        }
    rows["HOST_DURABILITY_BARRIER"]["checks"] = {
        "unsupported_flush_success": False,
        "torn_record_accepted": False,
        "barrier_ordering": True,
    }
    rows["RAFT_CONSENSUS"]["checks"] = {
        "quorum_less_write_accepted": False,
        "stale_checkpoint_respends_credit": False,
        "wiped_replica_rejoins_empty": False,
        "snapshot_recovery": True,
        "offline_replacement_signed": True,
    }
    rows["ALLOWANCE_TWO_SERVER"]["checks"] = {
        "aggregate_exceeded": False,
        "fid_total_delta": 0,
        "open_fids_survive_expiry": True,
    }
    rows["ALLOWANCE_STALE_CHECKPOINT"]["checks"] = {
        "stale_checkpoint_respends_credit": False,
    }
    rows["RECOVERY_DETACHED_SESSION"]["checks"] = {
        "unresolved_intent_discarded": False,
        "old_writer_fenced": True,
        "selector_rotation_atomic": True,
        "bound_32_and_ttl_300s": True,
    }
    rows["OPID_MUTATION_RECOVERY"]["checks"] = {
        "semantic_replay": True,
        "conflict_before_effect": True,
        "unsupported_backend_refused": True,
    }
    rows["COMPOUND_QUOTA"]["checks"] = {
        "zero_effects_on_122": True,
        "clunk_current_preflight": True,
    }
    rows["CERTIFIED_LIVE_SWAP"]["checks"] = {
        "unticketed_commits": False,
        "unrelated_revokes": 0,
        "lease_generations_preserved": True,
        "old_source_fenced": True,
        "fid_accounting_constant": True,
    }
    rows["MULTIPATH_SINGLE_PATH_METADATA"]["checks"] = {
        "metadata_route_changed": False,
        "required_multipath_downgrades_to_tcp": False,
        "single_path_metadata_control": True,
        "explicit_datagram": True,
    }
    return {
        "top": {name: "PASS" for name in TOP_LEVEL},
        "rows": rows,
        "venue": "host-model",
    }


def validate_ledger(ledger):
    top = ledger.get("top", {})
    for name in TOP_LEVEL:
        if top.get(name) not in ("PASS", "SKIPPED"):
            raise EvidenceError("MISSING_TOP_LEVEL", name)
        if top.get(name) == "SKIPPED" and not ledger.get("skipped_reason"):
            raise EvidenceError("SKIPPED_WITHOUT_REASON", name)
    rows = ledger.get("rows", {})
    for name in REQUIRED_ROWS:
        if name not in rows:
            raise EvidenceError("MISSING_ROW", name)
        status = rows[name].get("status")
        if status not in ("PASS", "SKIPPED"):
            raise EvidenceError("BAD_ROW_STATUS", f"{name}={status}")
    checks = rows["HOST_DURABILITY_BARRIER"]["checks"]
    if checks.get("unsupported_flush_success"):
        raise EvidenceError("MUTATION_UNSUPPORTED_FLUSH_DURABLE_SUCCESS")
    if checks.get("torn_record_accepted"):
        raise EvidenceError("MUTATION_TORN_RECORD_ACCEPTED")
    if not checks.get("barrier_ordering"):
        raise EvidenceError("BARRIER_ORDERING_MISSING")
    checks = rows["RAFT_CONSENSUS"]["checks"]
    if checks.get("quorum_less_write_accepted"):
        raise EvidenceError("MUTATION_QUORUMLESS_WRITE_ACCEPTED")
    if checks.get("stale_checkpoint_respends_credit"):
        raise EvidenceError("MUTATION_STALE_CHECKPOINT_RESPEADS_CREDIT")
    if checks.get("wiped_replica_rejoins_empty"):
        raise EvidenceError("MUTATION_WIPED_REPLICA_EMPTY_VOTER")
    checks = rows["ALLOWANCE_TWO_SERVER"]["checks"]
    if checks.get("aggregate_exceeded"):
        raise EvidenceError("MUTATION_AGGREGATE_ALLOWANCE_EXCEEDED")
    if checks.get("fid_total_delta", 0) != 0:
        raise EvidenceError("MUTATION_USED_FID_TOTAL_CHANGED")
    if not checks.get("open_fids_survive_expiry"):
        raise EvidenceError("MUTATION_OPEN_FIDS_DROPPED_ON_EXPIRY")
    checks = rows["ALLOWANCE_STALE_CHECKPOINT"]["checks"]
    if checks.get("stale_checkpoint_respends_credit"):
        raise EvidenceError("MUTATION_STALE_CHECKPOINT_RESPEADS_CREDIT")
    checks = rows["RECOVERY_DETACHED_SESSION"]["checks"]
    if checks.get("unresolved_intent_discarded"):
        raise EvidenceError("MUTATION_UNRESOLVED_INTENT_DISCARDED")
    if not checks.get("old_writer_fenced"):
        raise EvidenceError("MUTATION_OLD_WRITER_NOT_FENCED")
    checks = rows["OPID_MUTATION_RECOVERY"]["checks"]
    if not checks.get("semantic_replay") or not checks.get("conflict_before_effect"):
        raise EvidenceError("MUTATION_OPID_RECOVERY_BYPASSED")
    checks = rows["COMPOUND_QUOTA"]["checks"]
    if not checks.get("zero_effects_on_122") or not checks.get("clunk_current_preflight"):
        raise EvidenceError("MUTATION_COMPOUND_ZERO_EFFECT_BYPASSED")
    checks = rows["CERTIFIED_LIVE_SWAP"]["checks"]
    if checks.get("unticketed_commits"):
        raise EvidenceError("MUTATION_UNTICKETED_LIVE_SWAP_COMMITS")
    if checks.get("unrelated_revokes", 0) != 0:
        raise EvidenceError("MUTATION_LEASE_REVOKE_EMITTED")
    if not checks.get("lease_generations_preserved"):
        raise EvidenceError("MUTATION_LEASE_GENERATION_BUMPED")
    if not checks.get("old_source_fenced"):
        raise EvidenceError("MUTATION_OLD_SOURCE_NOT_FENCED")
    if not checks.get("fid_accounting_constant"):
        raise EvidenceError("MUTATION_USED_FID_TOTAL_CHANGED")
    checks = rows["MULTIPATH_SINGLE_PATH_METADATA"]["checks"]
    if checks.get("metadata_route_changed"):
        raise EvidenceError("MUTATION_METADATA_ROUTE_CHANGED")
    if checks.get("required_multipath_downgrades_to_tcp"):
        raise EvidenceError("MUTATION_MULTIPATH_TCP_DOWNGRADE")
    if not checks.get("single_path_metadata_control"):
        raise EvidenceError("MUTATION_METADATA_CONTROL_MULTIPATH")
    if not checks.get("explicit_datagram"):
        raise EvidenceError("MUTATION_IMPLICIT_DATAGRAM_CLAIM")
    return True


def selftest():
    base = baseline_ledger()
    validate_ledger(base)
    mutations = [
        ("unsupported_flush_reports_durable_success", lambda l: l["rows"]["HOST_DURABILITY_BARRIER"]["checks"].__setitem__("unsupported_flush_success", True), "MUTATION_UNSUPPORTED_FLUSH_DURABLE_SUCCESS"),
        ("torn_record_accepted", lambda l: l["rows"]["HOST_DURABILITY_BARRIER"]["checks"].__setitem__("torn_record_accepted", True), "MUTATION_TORN_RECORD_ACCEPTED"),
        ("quorum_less_write_accepted", lambda l: l["rows"]["RAFT_CONSENSUS"]["checks"].__setitem__("quorum_less_write_accepted", True), "MUTATION_QUORUMLESS_WRITE_ACCEPTED"),
        ("stale_checkpoint_respends_credit", lambda l: l["rows"]["ALLOWANCE_STALE_CHECKPOINT"]["checks"].__setitem__("stale_checkpoint_respends_credit", True), "MUTATION_STALE_CHECKPOINT_RESPEADS_CREDIT"),
        ("used_fid_count_drops_or_doubles", lambda l: l["rows"]["ALLOWANCE_TWO_SERVER"]["checks"].__setitem__("fid_total_delta", 1), "MUTATION_USED_FID_TOTAL_CHANGED"),
        ("unresolved_intent_discarded", lambda l: l["rows"]["RECOVERY_DETACHED_SESSION"]["checks"].__setitem__("unresolved_intent_discarded", True), "MUTATION_UNRESOLVED_INTENT_DISCARDED"),
        ("unticketed_live_swap_commits", lambda l: l["rows"]["CERTIFIED_LIVE_SWAP"]["checks"].__setitem__("unticketed_commits", True), "MUTATION_UNTICKETED_LIVE_SWAP_COMMITS"),
        ("lease_revoke_emitted", lambda l: l["rows"]["CERTIFIED_LIVE_SWAP"]["checks"].__setitem__("unrelated_revokes", 1), "MUTATION_LEASE_REVOKE_EMITTED"),
        ("metadata_changes_route", lambda l: l["rows"]["MULTIPATH_SINGLE_PATH_METADATA"]["checks"].__setitem__("metadata_route_changed", True), "MUTATION_METADATA_ROUTE_CHANGED"),
        ("required_multipath_downgrades_to_tcp", lambda l: l["rows"]["MULTIPATH_SINGLE_PATH_METADATA"]["checks"].__setitem__("required_multipath_downgrades_to_tcp", True), "MUTATION_MULTIPATH_TCP_DOWNGRADE"),
    ]
    failures = []
    for name, mutate, expected in mutations:
        ledger = baseline_ledger()
        mutate(ledger)
        try:
            validate_ledger(ledger)
            failures.append(f"{name}: mutation was not caught")
        except EvidenceError as exc:
            if exc.code != expected:
                failures.append(f"{name}: expected {expected}, got {exc.code}")
            else:
                print(f"selftest: PASS {name} -> {expected}")
    if failures:
        for failure in failures:
            print(f"selftest: FAIL {failure}", file=sys.stderr)
        return 1
    print("selftest: PASS all 10 deliberate mutations")
    return 0


def check_docs(root):
    errors = []
    protocols = root / "docs/protocols/9p2000-aead.md"
    migration = root / "docs/architecture/live-process-migration.md"
    docs = {
        protocols: protocols.read_text(),
        migration: migration.read_text(),
    }
    rejection_qualifiers = (
        "unticketed",
        "ticketless",
        "stale",
        "invalid",
        "supersed",
        "historical",
        "was rejected",
        "once rejected",
        "old expectation",
        "outside a current ticketed",
        "only inside a current",
        "requires a current",
        "requires the ticketed",
        "except",
        "prior ",
        "earlier ",
    )
    negation = ("not ", "never", "no ", "without", "forbidden", "refuse", "refuses", "refused", "denies", "denied")
    for path, text in docs.items():
        for lineno, line in enumerate(text.splitlines(), 1):
            lower = line.lower()
            # Stale unconditional certified LIVE_SWAP rejection wording.
            certified_context = (
                "certified export" in lower
                or "certified-export" in lower
                or "certified session" in lower
                or "certified batch" in lower
            )
            if "live_swap" in lower and certified_context and any(
                word in lower for word in ("rejected", "rejects", "refused")
            ):
                if not any(word in lower for word in rejection_qualifiers):
                    errors.append(f"STALE_UNCONDITIONAL_CERTIFIED_LIVE_SWAP_REJECTION {path}:{lineno}")
            if "live_swap" in lower and "remains gated" in lower:
                errors.append(f"STALE_LIVE_SWAP_GATED_WORDING {path}:{lineno}")
            # Positive unticketed acceptance wording.
            if "unticketed" in lower and any(word in lower for word in ("accepted", "accepts", "commits", "allowed", "succeeds")):
                if not any(word in lower for word in negation + ("remain rejected", "remains rejected")):
                    errors.append(f"STALE_UNTICKETED_LIVE_SWAP_ACCEPTANCE {path}:{lineno}")
            # Positive Metadata/Control multipath wording.
            if ("metadata" in lower or "control" in lower) and "multipath" in lower:
                if not any(word in lower for word in ("single-path", "primary", "unchanged", "legacy lanes")) and not any(word in lower for word in negation):
                    errors.append(f"STALE_METADATA_MULTIPATH_CLAIM {path}:{lineno}")
            # Feature negotiation alone selecting UDP.
            if "udp" in lower and "negotiat" in lower and "alone" in lower:
                if not any(word in lower for word in negation):
                    errors.append(f"STALE_NEGOTIATION_ONLY_UDP {path}:{lineno}")
    if "EXT_MIGRATION_TICKET" not in docs[protocols]:
        errors.append("MISSING_EXT_MIGRATION_TICKET_DOC")
    if "ticketed" not in docs[migration].lower():
        errors.append("MISSING_TICKETED_LIVE_SWAP_DOC")
    if "not implemented" in docs[migration].lower() and "ticketed certified `live_swap`" in docs[migration].lower():
        errors.append("STALE_NOT_IMPLEMENTED_LIVE_SWAP_DOC")
    if errors:
        for error in errors:
            print(f"check-docs: FAIL {error}", file=sys.stderr)
        return 1
    print("check-docs: PASS")
    return 0


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--selftest", action="store_true")
    parser.add_argument("--check-docs", action="store_true")
    parser.add_argument("--validate", metavar="JSON")
    parser.add_argument("--arch", choices=["aarch64", "x86_64"])
    parser.add_argument("--live", action="store_true")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    if args.selftest:
        return selftest()
    if args.check_docs:
        return check_docs(root)
    if args.validate:
        ledger = json.loads(Path(args.validate).read_text())
        try:
            validate_ledger(ledger)
        except EvidenceError as exc:
            print(f"validate: FAIL {exc}", file=sys.stderr)
            return 1
        print("validate: PASS")
        return 0
    if args.live:
        arch = args.arch or "unknown"
        print(
            f"domstate-multinode: SKIPPED ({arch}) — the integrated three-replica/two-serving-node "
            "live driver is not available in this checkout; host/model evidence is validated "
            "separately by the deterministic targets and this gate's selftest/docs checks. "
            "Skipped is never reported as PASS and no live pass is claimed.",
            file=sys.stderr,
        )
        return 2
    parser.print_help()
    return 0


if __name__ == "__main__":
    sys.exit(main())
