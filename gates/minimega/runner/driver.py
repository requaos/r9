"""Driver context and result binding for experiment host drivers."""

from __future__ import annotations

import json
import subprocess
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from .evidence import AttemptEvidence, utc_now
from .venue import MINIMEGA_COMMIT


@dataclass
class AssertionRecord:
    id: str
    status: str
    detail: str


@dataclass
class LegRecord:
    name: str
    status: str
    detail: str


@dataclass
class BenchmarkRecord:
    metric: str
    unit: str
    target: str
    measured: Any
    venue_budget_approved: bool = False
    status: str = "not-run"


class DriverContext:
    """Stable API handed to every experiment's driver.py `run(ctx)`."""

    def __init__(
        self,
        *,
        entry: dict[str, Any],
        arch: str,
        attempt_id: str,
        run_id: str,
        namespace: str,
        venue: Any,
        evidence: AttemptEvidence,
        plan: dict[str, Any],
        cc: Any,
        repo: Path,
    ):
        self.entry = entry
        self.experiment_id = entry["id"]
        self.arch = arch
        self.attempt_id = attempt_id
        self.run_id = run_id
        self.namespace = namespace
        self.venue = venue
        self.evidence = evidence
        self.plan = plan
        self.cc = cc
        self.repo = repo
        self.started_at = utc_now()
        self.assertions: list[AssertionRecord] = []
        self.legs: list[LegRecord] = []
        self.benchmarks: list[BenchmarkRecord] = []
        self.limitations: list[str] = []
        self.blocker: dict[str, str] | None = None

    def assertion(self, assertion_id: str, ok: bool, detail: str = "") -> None:
        status = "pass" if ok else "fail"
        self.assertions = [item for item in self.assertions if item.id != assertion_id]
        self.assertions.append(AssertionRecord(assertion_id, status, detail or status))

    def blocked(self, assertion_id: str, detail: str) -> None:
        self.assertions = [item for item in self.assertions if item.id != assertion_id]
        self.assertions.append(AssertionRecord(assertion_id, "blocked", detail))

    def leg(self, name: str, status: str, detail: str = "") -> None:
        if status not in ("pass", "fail", "blocked"):
            raise ValueError(f"invalid leg status {status!r}")
        self.legs = [item for item in self.legs if item.name != name]
        self.legs.append(LegRecord(name, status, detail or status))

    def benchmark(
        self,
        metric: str,
        unit: str,
        target: str,
        measured: Any = None,
        *,
        approved: bool = False,
        status: str | None = None,
    ) -> None:
        if status is None:
            if measured is None:
                status = "not-run"
            elif approved:
                status = "pass"
            else:
                status = "not-run"
        self.benchmarks_guard()
        self.benchmarks.append(BenchmarkRecord(metric, unit, target, measured, approved, status))

    def benchmarks_guard(self) -> None:
        if not hasattr(self, "benchmarks"):
            raise RuntimeError("benchmark state missing")

    def limitation(self, text: str) -> None:
        if text and text not in self.limitations:
            self.limitations.append(text)

    def set_blocker(self, name: str, reason: str = "") -> None:
        self.blocker = {"name": name, "reason": reason}

    def log(self, message: str) -> None:
        self.evidence.log(message)

    def planned_disks(self) -> list[dict[str, Any]]:
        disks: list[dict[str, Any]] = []
        for node in self.plan.get("nodes", []):
            for disk in node.get("disks", []):
                template = disk["pathTemplate"]
                path = template.replace("{runId}", self.run_id).replace("{node}", node["name"])
                disks.append({"node": node["name"], "path": path, "writable": True, "owned": True})
        return disks

    def finalize(self, *, evidence_class: str | None = None, default_namespace: str | None = None) -> dict[str, Any]:
        expected_ids = [item["id"] for item in self.entry.get("assertions", [])]
        reported = {item.id: item for item in self.assertions}
        assertions: list[dict[str, str]] = []
        missing: list[str] = []
        for assertion_id in expected_ids:
            record = reported.get(assertion_id)
            if record is None:
                missing.append(assertion_id)
                assertions.append(
                    {"id": assertion_id, "status": "fail", "detail": "required assertion was not reported"}
                )
            else:
                assertions.append({"id": record.id, "status": record.status, "detail": record.detail})
        for assertion_id, record in reported.items():
            if assertion_id not in expected_ids:
                assertions.append({"id": record.id, "status": record.status, "detail": record.detail})
        if not assertions:
            assertions.append({"id": "runner.zero-assertions", "status": "fail", "detail": "driver reported no assertions"})
        if not self.legs:
            legs = [{"name": "runner.required-legs", "status": "fail", "detail": "driver reported no required legs"}]
        else:
            legs = [{"name": leg.name, "status": leg.status, "detail": leg.detail} for leg in self.legs]

        status = "green"
        blocker = self.blocker
        if missing:
            status = "red"
        if any(item["status"] == "fail" for item in assertions) or any(
            item["status"] == "fail" for item in legs
        ):
            status = "red"
        if any(item["status"] == "blocked" for item in assertions) or any(
            item["status"] == "blocked" for item in legs
        ):
            if status != "red":
                status = "blocked"
            if blocker is None:
                first = next(
                    (item["detail"] for item in assertions if item["status"] == "blocked"),
                    "assertion blocked",
                )
                blocker = {"name": "assertion_blocked", "reason": first}
        if self.blocker is not None and status == "green":
            status = "blocked"
        if status == "blocked" and not (blocker and blocker.get("name")):
            blocker = {"name": "unspecified_blocker", "reason": "blocked without named cause"}
        if status == "green":
            functional_passed = True
        else:
            functional_passed = False
        if status != "green" and status != "blocked":
            status = "red"
        class_value = evidence_class or ("C" if self.experiment_id == "control.native-cc" else "M")
        benchmarks = [
            {
                "metric": bench.metric,
                "unit": bench.unit,
                "target": bench.target,
                "measured": bench.measured,
                "venueBudgetApproved": bench.venue_budget_approved,
                "status": bench.status,
            }
            for bench in self.benchmarks
        ]
        if not benchmarks:
            for bench in self.entry.get("benchmarks", []):
                benchmarks.append(
                    {
                        "metric": bench.get("metric", "benchmark"),
                        "unit": bench.get("unit", ""),
                        "target": str(bench.get("target", "")),
                        "measured": None,
                        "venueBudgetApproved": False,
                        "status": "not-run",
                    }
                )
        commit = git_commit_info(self.repo)
        result: dict[str, Any] = {
            "schemaVersion": "minimega.result.v1",
            "experimentId": self.experiment_id,
            "attemptId": self.attempt_id,
            "arch": self.arch,
            "venue": {
                "name": self.venue.name,
                "kind": self.venue.kind,
                "nativeArch": self.venue.native_arch,
                "capabilities": sorted(getattr(self.venue, "_capabilities", ["native-minimega", "native-cc", "kvm"])),
            },
            "startedAt": self.started_at,
            "finishedAt": utc_now(),
            "status": status,
            "functional": {
                "evidenceClass": class_value,
                "passed": functional_passed,
                "assertions": assertions,
            },
            "requiredLegs": legs,
            "benchmarks": benchmarks,
            "artifacts": [],
            "limitations": self.limitations,
            "blocker": blocker if status == "blocked" else None,
            "commit": commit,
            "namespace": {
                "name": default_namespace or self.namespace,
                "isolated": True,
                "globalClearUsed": False,
            },
            "disks": self.planned_disks() if self.plan else [],
        }
        return result


def git_commit_info(repo: Path) -> dict[str, Any]:
    def run(args: list[str]) -> str:
        proc = subprocess.run(
            ["git", *args],
            cwd=str(repo),
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            check=False,
        )
        return proc.stdout.strip() if proc.returncode == 0 else ""

    commit = run(["rev-parse", "HEAD"]) or "unknown"
    dirty = bool(run(["status", "--porcelain"]))
    return {"r9Commit": commit, "minimegaCommit": MINIMEGA_COMMIT, "dirty": dirty}


def make_blocked_result(
    *,
    entry: dict[str, Any],
    arch: str,
    attempt_id: str,
    venue_summary: dict[str, Any],
    blocker: str,
    reason: str,
    namespace: str | None = None,
    repo: Path | None = None,
    disks: list[dict[str, Any]] | None = None,
    started_at: str | None = None,
) -> dict[str, Any]:
    started = started_at or utc_now()
    assertions = [
        {"id": item["id"], "status": "blocked", "detail": reason}
        for item in entry.get("assertions", [])
    ]
    if not assertions:
        assertions = [{"id": "runner.blocked", "status": "blocked", "detail": reason}]
    benchmarks = []
    for bench in entry.get("benchmarks", []):
        benchmarks.append(
            {
                "metric": bench.get("metric", "benchmark"),
                "unit": bench.get("unit", ""),
                "target": str(bench.get("target", "")),
                "measured": None,
                "venueBudgetApproved": False,
                "status": "blocked",
            }
        )
    evidence_class = "C" if entry.get("id") == "control.native-cc" else "M"
    venue_kind = venue_summary.get("kind", "local")
    if venue_kind not in ("lima", "ssh", "local"):
        venue_kind = "local"
    return {
        "schemaVersion": "minimega.result.v1",
        "experimentId": entry["id"],
        "attemptId": attempt_id,
        "arch": arch,
        "venue": {
            "name": venue_summary.get("name", "unresolved"),
            "kind": venue_kind,
            "nativeArch": venue_summary.get("nativeArch", arch),
            "capabilities": venue_summary.get("capabilities") or [f"unresolved:{arch}"],
        },
        "startedAt": started,
        "finishedAt": utc_now(),
        "status": "blocked",
        "functional": {"evidenceClass": evidence_class, "passed": False, "assertions": assertions},
        "requiredLegs": [{"name": "runner.preconditions", "status": "blocked", "detail": f"{blocker}: {reason}"}],
        "benchmarks": benchmarks,
        "artifacts": [],
        "limitations": [reason],
        "blocker": {"name": blocker, "reason": reason},
        "commit": git_commit_info(repo or Path.cwd()),
        "namespace": {
            "name": namespace or f"mm-{attempt_id}"[:64],
            "isolated": True,
            "globalClearUsed": False,
        },
        "disks": disks or [],
    }
