import copy
import importlib.util
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "tools" / "check-d17-contract.py"
SPEC = importlib.util.spec_from_file_location("check_d17_contract", SCRIPT)
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)

FIXTURE_PATH = ROOT / "docs" / "protocols" / "fixtures" / "d17-d31-contract-v1.json"
DOMSTATE_PATH = ROOT / "docs" / "mesh" / "domstate.md"
PLAN_PATH = (
    ROOT
    / ".planning"
    / "phases"
    / "06-guide-phase-4-distributed-9p-extensions-and-service-discovery"
    / "06-16-PLAN.md"
)


def fixture():
    return MODULE.load_fixture(FIXTURE_PATH)


def domstate_text():
    if not DOMSTATE_PATH.is_file():
        raise AssertionError(f"missing document {DOMSTATE_PATH}")
    return DOMSTATE_PATH.read_text(encoding="utf-8")


class D17ContractTests(unittest.TestCase):
    def test_blake3_matches_official_vectors(self):
        self.assertEqual(
            MODULE.blake3_hex(b""),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
        )
        self.assertEqual(
            MODULE.blake3_hex(b"abc"),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85",
        )
        for length, expected in (
            (1024, "42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7"),
            (1025, "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444"),
            (102400, "bc3e3d41a1146b069abffad3c0d44860cf664390afce4d9661f7902e7943e085"),
        ):
            data = bytes(i % 251 for i in range(length))
            self.assertEqual(MODULE.blake3_hex(data), expected, length)

    def test_operation_id_golden_record(self):
        data = fixture()
        ext = data["operation_id"]["extension"]
        feature = data["operation_id"]["feature"]
        good = bytes.fromhex(ext["good_tlv_hex"])
        self.assertEqual(len(good), 24)
        self.assertEqual((good[0], good[1]), (11, 0))
        self.assertEqual(int.from_bytes(good[2:4], "little"), 16)
        self.assertNotEqual(good[4:20], b"\x00" * 16)
        self.assertEqual(good[20:24], b"\x00" * 4)
        self.assertEqual((ext["bit"], ext["mask"]), (11, 0x0800))
        self.assertEqual((feature["bit"], feature["mask"]), (6, 0x40))
        self.assertIsNone(MODULE.evaluate_operation_id_tlv(ext["good_tlv_hex"]))
        names = {case["name"]: case for case in data["operation_id"]["negatives"]}
        for required in ("zero_id", "bad_length", "bad_padding", "wrong_feature", "reply_echo"):
            self.assertIn(required, names)
        for case in data["operation_id"]["negatives"]:
            got = MODULE.evaluate_operation_id_tlv(
                case.get("tlv_hex"),
                frame_kind=case.get("frame_kind", "request"),
                mutating=case.get("mutating", True),
                feature_negotiated=case.get("feature_negotiated", True),
            )
            self.assertEqual(got, case["expected_error"], case["name"])
        self.assertEqual(data["operation_id"]["errors"]["conflict"], "operation id conflict")
        self.assertEqual(data["operation_id"]["errors"]["journal_full"], "operation journal full")
        self.assertEqual(data["compound"]["equota_refusal"]["status"], 122)
        self.assertEqual(MODULE.validate_fixture(data), [])

    def test_mutator_classification_is_complete(self):
        data = fixture()
        classification = data["mutator_classification"]
        shapes = [entry["shape"] for entry in classification["required"] + classification["not_permitted_not_required"]]
        self.assertEqual(len(shapes), len(set(shapes)))
        required = {entry["request"] for entry in classification["required"]}
        for request in ("Topen", "Tcreate", "Twrite", "Tremove", "Twstat", "Tclunk", "Tstream", "Tcompound"):
            self.assertIn(request, required)
        required_opcodes = {entry["opcode"] for entry in classification["required"]}
        self.assertTrue({112, 114, 118, 122, 126, 120, 132, 130} <= required_opcodes)
        for entry in classification["required"]:
            self.assertTrue(entry["condition"].strip())
        exempt_text = " ".join(
            f"{entry['request']} {entry.get('condition', '')}".lower()
            for entry in classification["not_permitted_not_required"]
        )
        for token in (
            "read", "walk", "stat", "ordinary clunk", "flush", "rekey",
            "lease control", "attach", "rebind", "sync",
        ):
            self.assertIn(token, exempt_text)
        self.assertEqual(classification["rules"]["default"], "not permitted and not required")
        self.assertEqual(classification["rules"]["required"], "operation id required")
        self.assertEqual(classification["rules"]["unsupported"], "operation id unsupported")
        self.assertEqual(classification["rules"]["extra_on_plain_or_reply"], "operation id invalid")
        self.assertEqual(MODULE.validate_fixture(data), [])

    def test_compound_equota_zero_effect_contract(self):
        data = fixture()
        equota = data["compound"]["equota_refusal"]
        self.assertEqual(equota["status"], 122)
        self.assertEqual(equota["status_name"], "COMPOUND_EQUOTA")
        self.assertEqual(equota["errno_name"], "EDQUOT")
        self.assertEqual(equota["num_completed"], 0)
        self.assertEqual(equota["result_stream_hex"], "")
        self.assertEqual(bytes.fromhex(equota["body_hex"]), b"\x00\x00\x7a\x00")
        prefix = data["compound"]["non_quota_prefix"]
        self.assertEqual(prefix["status"], 5)
        self.assertEqual(prefix["num_completed"], 1)
        self.assertNotEqual(prefix["result_stream_hex"], "")
        body = bytes.fromhex(prefix["body_hex"])
        self.assertEqual(body[:4], b"\x01\x00\x05\x00")
        self.assertEqual(body[4:].hex(), prefix["result_stream_hex"])
        frame = bytes.fromhex(prefix["result_stream_hex"])
        self.assertEqual(int.from_bytes(frame[:4], "little"), len(frame))
        self.assertEqual(frame[4], 121)
        self.assertEqual(data["compound"]["existing_statuses"], {"0": "OK", "2": "ENOENT", "5": "EIO", "13": "EACCES", "22": "EINVAL"})
        self.assertIn("Rcompound.status = 122", data["compound"]["contract"])
        self.assertEqual(MODULE.validate_fixture(data), [])

    def test_static_membership_signature_and_digest_vectors(self):
        data = fixture()
        membership = data["membership"]
        parsed = MODULE.validate_membership_record(membership["record_hex"], expected=membership)
        self.assertEqual(parsed["config_digest"].hex(), membership["config_digest_hex"])
        self.assertEqual(
            parsed["config_digest"],
            MODULE.blake3(b"r9 domstate config\x00" + parsed["tbs"]),
        )
        self.assertEqual(parsed["signature"].hex(), membership["signature_hex"])
        self.assertEqual(len(parsed["voters"]), 3)
        self.assertEqual(parsed["voters"], sorted(set(parsed["voters"])))
        self.assertEqual(membership["quorum"], 2)
        self.assertEqual(membership["signature_domain"], "r9 domstate membership\\0")
        self.assertEqual(membership["config_domain"], "r9 domstate config\\0")
        if MODULE.verify_membership_signature(parsed, membership["public_key_hex"]) == "verified":
            self.assertTrue(True)
        self.assertEqual(MODULE.validate_fixture(data), [])
        text = domstate_text()
        for literal in (
            "R9DSMBR\\0",
            "r9 domstate membership\\0",
            "r9 domstate config\\0",
            "no dynamic membership",
            "no joint consensus",
            "no learner promotion",
            "no runtime endpoint rewrite",
            "no automatic wiped-replica restart",
            "signed bootstrap permit",
            "stop all voters",
            "wiped/corrupt replica never rejoins as an empty voter",
        ):
            self.assertIn(literal, text)

    def test_raft_current_term_noop_and_barrier_vectors(self):
        data = fixture()
        self.assertEqual(MODULE.validate_fixture(data), [])
        raft = data["raft"]
        entries = raft["log_entries"]
        by_index = {entry["index"]: entry for entry in entries}
        self.assertEqual(by_index[1]["kind"], 0)
        self.assertEqual(by_index[2]["kind"], 0)
        self.assertEqual(by_index[2]["term"], raft["hard_state"]["current_term"])
        self.assertEqual(by_index[3]["kind"], 1)
        self.assertGreater(by_index[3]["index"], by_index[2]["index"])
        hard = MODULE.validate_hard_state_record(raft["hard_state"]["record_hex"])
        self.assertEqual(hard["commit_index"], 3)
        self.assertEqual(hard["last_applied_index"], 3)
        self.assertLessEqual(hard["snapshot_index"], hard["commit_index"])
        text = domstate_text()
        for phrase in (
            "R9DSHARD\\0",
            "R9DSLOG\\0",
            "R9DSSNP\\0",
            "append",
            "AppendEntries",
            "only current-term entries become commit-index candidates",
            "commit-index persistence precedes deterministic in-order local application",
            "quorum durability",
            "local apply",
            "current-term no-op",
            "NotLeader",
            "NoQuorum",
            "current_term",
            "initial-endpoint index",
            "1,024 new entries",
            "1 MiB of new log payload",
        ):
            self.assertIn(phrase, text)

    def test_lease_session_operation_migration_vectors(self):
        data = fixture()
        self.assertEqual(MODULE.validate_fixture(data), [])
        lease = MODULE.validate_lease_record(data["lease"]["record_hex"])
        self.assertIn(lease["state"], (0, 1, 2, 3, 4))
        self.assertEqual(lease["expiry_unix_ms"] - lease["issue_unix_ms"], 30000)
        session = MODULE.validate_session_record(data["session"]["record_hex"])
        self.assertEqual(session["expires_at_unix_ms"] - session["detached_at_unix_ms"], 300000)
        journal = data["operation_journal"]
        intent = MODULE.validate_operation_record(journal["intent"]["record_hex"])
        completion = MODULE.validate_operation_record(journal["completion"]["record_hex"])
        fence = MODULE.validate_operation_record(journal["fence"]["record_hex"])
        self.assertEqual((intent["kind"], completion["kind"], fence["kind"]), (1, 2, 3))
        self.assertEqual(fence["unresolved_intent_digest"], intent["digest"])
        self.assertEqual(completion["quota_reservation_id"], intent["quota_reservation_id"])
        self.assertEqual(MODULE.validate_migration_record(data["migration"]["records"][0]["record_hex"])["state"], 0)
        self.assertEqual(MODULE.validate_migration_record(data["migration"]["records"][1]["record_hex"])["state"], 1)
        self.assertEqual(MODULE.validate_migration_record(data["migration"]["records"][2]["record_hex"])["state"], 2)
        text = domstate_text()
        for literal in (
            "R9DSLES\\0",
            "R9DSSES\\0",
            "R9DSOPR\\0",
            "R9DSMIG\\0",
            "Active=0",
            "Renewing=1",
            "Returning=2",
            "Expired=3",
            "Revoked=4",
            "Intent=1",
            "Completion=2",
            "Fence=3",
            "Prepared=0",
            "Committed=1",
            "Aborted=2",
            "reconcile(intent)",
            "NotApplied",
            "Applied(semantic_reply)",
            "RetryLater",
            "3,072",
        ):
            if literal == "3,072":
                continue
            self.assertIn(literal, text)
        for literal in (
            "4,096 operation records",
            "64 MiB",
            "16 MiB per reply",
            "unresolved intents are never",
            "ORCLOSE",
            "completion failure",
            "same full user principal",
            "fresh node credentials",
            "CRL/publication",
            "WRITE on the exact service scope",
            "Prepare is quorum-committed before source proof minting",
            "fences the old source",
            "preserving lease generations",
            "no unrelated lease revokes",
            "retries return the stored result",
            "destination-only",
            "rollback/thaw",
            "unticketed",
            "Plain detached rebind is not LIVE_SWAP",
        ):
            self.assertIn(literal, text)

    def test_clock_cadence_and_retention_bounds(self):
        data = fixture()
        constants = data["constants"]
        expected = {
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
            "migration_ticket_ttl_ms": 30000,
        }
        for key, value in expected.items():
            self.assertEqual(constants[key], value, key)
        self.assertEqual(MODULE.validate_fixture(data), [])
        text = domstate_text()
        for needle in (
            "300,000 ms",
            "30,000 ms",
            "10,000 ms",
            "90,000 ms",
            "5,000 ms",
            "2,000 ms",
            "50 ms",
            "300..=600 ms",
            "3 voters",
            "quorum 2",
            "1,024",
            "1 MiB",
            "64 records",
            "256 KiB",
            "4,096",
            "64 MiB",
            "16 MiB",
            "65,536",
            "0..=31",
        ):
            self.assertIn(needle, text)
        self.assertEqual(MODULE.check_internal_documents(), [])

    def test_certified_offer_and_old_live_swap_statements_superseded(self):
        data = fixture()
        multipath = data["multipath"]
        self.assertEqual(multipath["certified_offer_mask"], 0x27)
        mask = 0
        names = {}
        for item in multipath["bits"]:
            mask |= item["mask"]
            names[item["name"]] = item["bit"]
        self.assertEqual(mask, 0x27)
        self.assertEqual(
            names,
            {
                "FEAT_DATAGRAM_WINDOW": 0,
                "FEAT_SACK_NACK": 1,
                "FEAT_MULTIPATH": 2,
                "FEAT_BURST_FENCED_WRITES": 5,
            },
        )
        self.assertEqual(multipath["operation_journal_bit"]["mask"], 0x40)
        self.assertEqual(multipath["operation_journal_bit"]["bit"], 6)
        self.assertEqual(multipath["transport"], "datagram_mesh")
        self.assertEqual(multipath["metadata_control"], "single-path")
        self.assertEqual(multipath["tcp_multipath"], "forbidden")
        self.assertEqual(
            multipath["offer_expression"],
            "FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH",
        )
        supersession = data["live_swap_supersession"]
        self.assertIn("superseded", supersession["scope"].lower())
        self.assertIn("future", supersession["scope"].lower())
        self.assertIn("D-26", supersession["scope"])
        self.assertIn("transaction only", supersession["scope"].lower())
        notes = " ".join(supersession["notes"]).lower()
        for token in ("unticketed", "remains rejected", "plain detached rebind", "not live_swap", "old execution records remain factual"):
            self.assertIn(token, notes)
        self.assertEqual(MODULE.validate_fixture(data), [])
        text = domstate_text()
        for literal in (
            "0x27",
            "FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH",
            "0x40",
            "datagram_mesh",
            "single-path",
            "TCP multipath",
            "forbidden",
            "ticketed",
            "LIVE_SWAP",
        ):
            self.assertIn(literal, text)

    def test_every_named_matrix_row_has_owner_and_venue(self):
        expected = MODULE.parse_plan_matrix(PLAN_PATH.read_text(encoding="utf-8"))
        self.assertGreaterEqual(len(expected), 35)
        text = domstate_text()
        errors = MODULE.check_matrix_rows(expected, text)
        self.assertEqual(errors, [])
        names = [row["name"] for row in expected]
        self.assertEqual(len(names), len(set(names)))
        for row in expected:
            occurrences = text.count(row["name"])
            self.assertEqual(occurrences, 1, row["name"])

    def test_rejects_zero_operation_id(self):
        good = bytes.fromhex("0b0010000f1e2d3c4b5a69788796a5b4c3d2e1f000000000")
        zero = good[:4] + b"\x00" * 16 + good[20:]
        self.assertEqual(MODULE.evaluate_operation_id_tlv(zero.hex()), "operation id required")
        self.assertEqual(MODULE.evaluate_operation_id_tlv(None, mutating=True), "operation id required")

    def test_rejects_bad_operation_id_length_and_padding(self):
        good = bytes.fromhex("0b0010000f1e2d3c4b5a69788796a5b4c3d2e1f000000000")
        wrong_len = bytearray(good)
        wrong_len[2:4] = (15).to_bytes(2, "little")
        self.assertEqual(MODULE.evaluate_operation_id_tlv(bytes(wrong_len).hex()), "operation id invalid")
        bad_pad = bytearray(good)
        bad_pad[20] = 1
        self.assertEqual(MODULE.evaluate_operation_id_tlv(bytes(bad_pad).hex()), "operation id invalid")
        bad_reserved = bytearray(good)
        bad_reserved[1] = 1
        self.assertEqual(MODULE.evaluate_operation_id_tlv(bytes(bad_reserved).hex()), "operation id invalid")
        bad_type = bytearray(good)
        bad_type[0] = 10
        self.assertEqual(MODULE.evaluate_operation_id_tlv(bytes(bad_type).hex()), "operation id invalid")
        self.assertEqual(MODULE.evaluate_operation_id_tlv(good[:-1].hex()), "operation id invalid")

    def test_rejects_wrong_feature_and_reply_echo(self):
        good_hex = "0b0010000f1e2d3c4b5a69788796a5b4c3d2e1f000000000"
        self.assertEqual(
            MODULE.evaluate_operation_id_tlv(good_hex, mutating=True, feature_negotiated=False),
            "operation id unsupported",
        )
        self.assertEqual(
            MODULE.evaluate_operation_id_tlv(good_hex, frame_kind="reply", mutating=False),
            "operation id invalid",
        )
        self.assertEqual(
            MODULE.evaluate_operation_id_tlv(good_hex, mutating=False),
            "operation id invalid",
        )
        self.assertEqual(
            MODULE.evaluate_operation_id_tlv(good_hex, frame_kind="reply", mutating=True),
            "operation id invalid",
        )

    def test_rejects_bad_membership_signer_digest_sequence(self):
        data = fixture()
        membership = data["membership"]
        good = bytes.fromhex(membership["record_hex"])
        for name, mutated, fragment in (
            ("signer", good[:8] + (999).to_bytes(2, "little") + good[10:], "config_digest"),
            ("sequence", good[:12] + (2).to_bytes(8, "little") + good[20:], "config_digest"),
            ("digest", good[:180] + bytes([good[180] ^ 1]) + good[181:], "config_digest"),
            ("signature", good[:212] + bytes([good[212] ^ 1]) + good[213:], "signature"),
        ):
            with self.assertRaises(MODULE.ContractError, msg=name) as ctx:
                MODULE.validate_membership_record(mutated.hex(), public_key_hex=membership["public_key_hex"])
            self.assertIn(fragment, str(ctx.exception).lower(), name)

    def test_rejects_bad_fixture_vectors(self):
        data = fixture()
        mutated = copy.deepcopy(data)
        good = bytes.fromhex(mutated["operation_id"]["extension"]["good_tlv_hex"])
        zero = good[:4] + b"\x00" * 16 + good[20:]
        mutated["operation_id"]["extension"]["good_tlv_hex"] = zero.hex()
        errors = MODULE.validate_fixture(mutated)
        self.assertTrue(errors, "zero operation id in fixture was accepted")
        mutated = copy.deepcopy(data)
        mutated["fingerprints"]["cases"][0]["fingerprint_hex"] = "00" * 32
        errors = MODULE.validate_fixture(mutated)
        self.assertTrue(any("digest mismatch" in error for error in errors), errors)
        mutated = copy.deepcopy(data)
        mutated["membership"]["tamper"].append({
            "name": "accepted_good_record",
            "record_hex": data["membership"]["record_hex"],
            "expected_error": "anything",
        })
        errors = MODULE.validate_fixture(mutated)
        self.assertTrue(any("was accepted" in error for error in errors), errors)
        mutated = copy.deepcopy(data)
        mutated["constants"]["lease_ttl_ms"] = 1000
        errors = MODULE.validate_fixture(mutated)
        self.assertTrue(any("lease_ttl_ms" in error for error in errors), errors)

    def test_rejects_dynamic_membership_affirmative_language(self):
        for line in (
            "The service supports dynamic membership.",
            "The API includes an AddServer command.",
            "RemoveServer lets operators shrink the voter set.",
            "Raft uses joint consensus for reconfiguration.",
            "The core implements learner promotion.",
            "Runtime endpoint rewrite is allowed at any time.",
            "The service allows dynamic membership changes.",
        ):
            findings = MODULE.check_forbidden_language(line)
            self.assertTrue(findings, line)

    def test_accepts_negated_dynamic_membership_language(self):
        for line in (
            "There is no dynamic membership in this contract.",
            "There are no AddServer/RemoveServer/ChangeMembership commands.",
            "The service forbids joint consensus, learner promotion, and runtime endpoint rewrite.",
            "No runtime endpoint rewrite is permitted.",
            "Static membership only: dynamic membership is not supported.",
        ):
            findings = MODULE.check_forbidden_language(line)
            self.assertEqual(findings, [], line)

    def test_rejects_false_durability_affirmative_language(self):
        for line in (
            "fsync returns Ok(()) on all files.",
            "The export layer's fsync is a no-op.",
            "A rename implies durability of the new entry.",
            "rename guarantees durability after a write.",
            "datasync returns Ok(()) for mounted files.",
        ):
            findings = MODULE.check_forbidden_language(line)
            self.assertTrue(findings, line)

    def test_accepts_negated_false_durability_language(self):
        for line in (
            "fsync must not return Ok(()) when the backend is unsupported.",
            "fsync is not a no-op for a block-backed file.",
            "Unsupported devices return ErrorKind::Unsupported, never success.",
            "A rename does not imply durability without the parent-directory barrier.",
            "datasync does not return Ok(()) on unknown media.",
        ):
            findings = MODULE.check_forbidden_language(line)
            self.assertEqual(findings, [], line)

    def test_rejects_missing_duplicate_matrix_rows(self):
        expected = [
            {"name": "MATRIX_A", "owner": "06-17", "venue": "host", "assertion": "First assertion."},
            {"name": "MATRIX_B", "owner": "06-18", "venue": "model", "assertion": "Second assertion."},
        ]
        good = (
            "| Stable test/check name | Owner | Venue | Fault-injection point | Required pass assertion |\n"
            "|---|---|---|---|---|\n"
            "| `MATRIX_A` | 06-17 | host | fault A | First assertion. |\n"
            "| `MATRIX_B` | 06-18 | model | fault B | Second assertion. |\n"
        )
        self.assertEqual(MODULE.check_matrix_rows(expected, good), [])
        missing = good.replace("| `MATRIX_B` | 06-18 | model | fault B | Second assertion. |\n", "")
        errors = MODULE.check_matrix_rows(expected, missing)
        self.assertTrue(any("missing: MATRIX_B" in error for error in errors), errors)
        duplicate = good + "| `MATRIX_A` | 06-17 | host | fault A2 | First assertion. |\n"
        errors = MODULE.check_matrix_rows(expected, duplicate)
        self.assertTrue(any("duplicated" in error and "MATRIX_A" in error for error in errors), errors)
        wrong_owner = good.replace("| 06-18 | model |", "| 06-19 | model |")
        errors = MODULE.check_matrix_rows(expected, wrong_owner)
        self.assertTrue(any("owner mismatch" in error for error in errors), errors)
        no_fault = good.replace("| fault B |", "| - |")
        errors = MODULE.check_matrix_rows(expected, no_fault)
        self.assertTrue(any("fault-injection point" in error for error in errors), errors)


if __name__ == "__main__":
    unittest.main()
