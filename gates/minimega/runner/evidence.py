"""Per-attempt evidence directories, allowlists, and summaries."""

from __future__ import annotations

import json
import os
import re
import shutil
import tempfile
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Iterable, Mapping, Sequence

from .contracts import validate_plan, validate_result

ATTEMPT_FILES = (
    "experiment.json",
    "topology.mm",
    "images.json",
    "runner.log",
    "result.json",
    "summary.md",
)
ATTEMPT_DIRS = ("cc-responses", "serial", "pcaps", "guest-results")

MAX_ARTIFACT_BYTES = 64 * 1024 * 1024
MAX_RUN_ARTIFACT_BYTES = 256 * 1024 * 1024

_SECRET_PATTERNS = (
    re.compile(r"(^|/)(id_[a-z0-9]+|.*\.key|.*\.priv|.*\.pem|.*\.psk|.*\.secret|.*\.p12|.*\.pfx)$", re.I),
    re.compile(r"(^|/)(keys|secrets|private)(/|$)", re.I),
    re.compile(r"(^|/)ca\.key$"),
    re.compile(r"(^|/)dom\.psk$"),
)
_DISK_PATTERNS = (
    re.compile(r"\.(img|raw|qcow|qcow2|qed|vmdk|vhd|vhdx)$", re.I),
    re.compile(r"(^|/)\.partial-", re.I),
    re.compile(r"\.(sock|socket)$", re.I),
    re.compile(r"(^|/)(disks?)(/|$)", re.I),
)
_TABLE_SAFE = re.compile(r"[\t\r\n]+")


class EvidenceError(ValueError):
    """Fail-closed evidence violation."""


def utc_now() -> str:
    return datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z")


def _safe_component(text: str, name: str) -> str:
    if not isinstance(text, str) or not text or "/" in text or "\\" in text or text in (".", ".."):
        raise EvidenceError(f"unsafe {name}: {text!r}")
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", text):
        raise EvidenceError(f"unsafe {name}: {text!r}")
    return text


def validate_owned_run_dir(path: Path | str) -> Path:
    """Refuse a non-fresh run directory (existing non-empty dir, symlink, or file)."""
    candidate = Path(path)
    if candidate.is_symlink():
        raise EvidenceError(f"run directory may not be a symlink: {candidate}")
    if candidate.exists():
        if not candidate.is_dir():
            raise EvidenceError(f"run path exists and is not a directory: {candidate}")
        if any(candidate.iterdir()):
            raise EvidenceError(f"run directory already exists and is non-empty: {candidate}")
    return candidate


def _atomic_write_text(destination: Path, text: str) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    if destination.is_symlink():
        raise EvidenceError(f"refusing symlink destination: {destination}")
    fd, tmp_name = tempfile.mkstemp(prefix=f".{destination.name}.", dir=str(destination.parent))
    tmp_path = Path(tmp_name)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(text)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(tmp_path, destination)
    except Exception:
        try:
            tmp_path.unlink()
        except OSError:
            pass
        raise


def check_artifact_path(relative: str) -> str:
    if not isinstance(relative, str) or not relative or relative.startswith("/") or "\\" in relative:
        raise EvidenceError(f"artifact path is not relative: {relative!r}")
    if "\x00" in relative or "\n" in relative or "\r" in relative:
        raise EvidenceError(f"artifact path contains control characters: {relative!r}")
    parts = relative.split("/")
    if any(part in ("", ".", "..") for part in parts):
        raise EvidenceError(f"artifact path escapes its directory: {relative!r}")
    if parts[0] not in ATTEMPT_DIRS and relative not in ATTEMPT_FILES:
        raise EvidenceError(f"artifact is outside the allowlisted evidence layout: {relative!r}")
    for pattern in _SECRET_PATTERNS:
        if pattern.search(relative):
            raise EvidenceError(f"secret/private key material is not uploadable: {relative!r}")
    for pattern in _DISK_PATTERNS:
        if pattern.search(relative):
            raise EvidenceError(f"writable disk/socket material is not uploadable: {relative!r}")
    return relative


class AttemptEvidence:
    """Owns exactly one attempt directory under target/minimega/<experiment>/<run-id>."""

    def __init__(self, root: Path, experiment_id: str, run_id: str):
        self.root = Path(root)
        self.experiment_id = _safe_component(experiment_id, "experiment id")
        self.run_id = _safe_component(run_id, "run id")
        self.path = self.root / self.experiment_id / self.run_id
        if self.path.is_symlink() or self.path.exists():
            raise EvidenceError(f"run directory already exists: {self.path}")
        self.path.mkdir(parents=True)
        for dirname in ATTEMPT_DIRS:
            (self.path / dirname).mkdir()
        self._artifact_bytes = 0
        self._file_sizes: dict[str, int] = {}
        self._log_path = self.path / "runner.log"
        self.log(f"attempt {self.experiment_id} {self.run_id} start")

    def _destination(self, relative: str) -> Path:
        check_artifact_path(relative)
        base = self.path.resolve()
        destination = (self.path / relative).resolve(strict=False)
        try:
            destination.relative_to(base)
        except ValueError as exc:
            raise EvidenceError(f"artifact path escapes evidence directory: {relative!r}") from exc
        if destination == base:
            raise EvidenceError(f"artifact path names evidence directory: {relative!r}")
        if destination.is_symlink():
            raise EvidenceError(f"refusing symlink destination: {relative!r}")
        return destination

    def _charge_bytes(self, relative: str, size: int, max_bytes: int) -> None:
        if size > max_bytes:
            raise EvidenceError(f"artifact exceeds {max_bytes} bytes: {relative}")
        previous = self._file_sizes.get(relative, 0)
        new_total = self._artifact_bytes - previous + size
        if new_total > MAX_RUN_ARTIFACT_BYTES:
            raise EvidenceError("attempt artifact budget exceeded")
        self._artifact_bytes = new_total
        self._file_sizes[relative] = size

    def log(self, message: str) -> None:
        line = f"[{utc_now()}] {message}\n"
        with self._log_path.open("a", encoding="utf-8") as handle:
            handle.write(line)

    def write_text(self, name: str, content: str, *, max_bytes: int | None = None) -> str:
        if not isinstance(content, str):
            raise EvidenceError(f"write_text content must be a string: {name!r}")
        destination = self._destination(name)
        encoded = content.encode("utf-8")
        self._charge_bytes(name, len(encoded), MAX_ARTIFACT_BYTES if max_bytes is None else max_bytes)
        _atomic_write_text(destination, content)
        return name

    def write_json(self, name: str, value: Any, *, kind: str | None = None) -> str:
        if kind is None and name == "result.json":
            kind = "result"
        if kind == "plan":
            errors = validate_plan(value)
        elif kind == "result":
            errors = validate_result(value)
        elif kind is None:
            errors = []
        else:
            raise EvidenceError(f"unknown contract kind: {kind!r}")
        if errors:
            raise EvidenceError(f"{name} failed contract validation: " + "; ".join(errors))
        try:
            text = json.dumps(value, indent=2, sort_keys=True, allow_nan=False) + "\n"
        except (TypeError, ValueError) as exc:
            raise EvidenceError(f"{name} is not valid JSON: {exc}") from exc
        return self.write_text(name, text)

    def copy_file(self, source: Path, relative: str, *, max_bytes: int | None = None) -> str:
        destination = self._destination(relative)
        source = Path(source)
        if source.is_symlink() or not source.is_file():
            raise EvidenceError(f"not a regular file: {source}")
        size = source.stat().st_size
        self._charge_bytes(
            relative,
            size,
            MAX_ARTIFACT_BYTES if max_bytes is None else max_bytes,
        )
        destination.parent.mkdir(parents=True, exist_ok=True)
        fd, tmp_name = tempfile.mkstemp(prefix=f".{destination.name}.", dir=str(destination.parent))
        tmp_path = Path(tmp_name)
        try:
            with source.open("rb") as src, os.fdopen(fd, "wb") as dst:
                shutil.copyfileobj(src, dst)
                dst.flush()
                os.fsync(dst.fileno())
            os.replace(tmp_path, destination)
        except Exception:
            try:
                tmp_path.unlink()
            except OSError:
                pass
            raise
        return relative

    def copy_tree(self, source: Path, relative_dir: str, *, skip: tuple[str, ...] = ()) -> list[str]:
        source = Path(source)
        check_artifact_path(relative_dir)
        copied: list[str] = []
        if not source.exists():
            return copied
        if source.is_symlink():
            raise EvidenceError(f"refusing symlinked source tree: {source}")
        if not source.is_dir():
            raise EvidenceError(f"not a directory: {source}")
        for root, dirs, files in os.walk(source, followlinks=False):
            root_path = Path(root)
            for dirname in sorted(dirs):
                dir_path = root_path / dirname
                if dir_path.is_symlink():
                    raise EvidenceError(f"refusing symlink in evidence source tree: {dir_path}")
            for filename in sorted(files):
                item = root_path / filename
                if item.is_symlink():
                    raise EvidenceError(f"refusing symlink in evidence source tree: {item}")
                if not item.is_file():
                    continue
                rel = item.relative_to(source).as_posix()
                if any(rel == prefix or rel.startswith(prefix + "/") for prefix in skip):
                    continue
                copied.append(self.copy_file(item, f"{relative_dir}/{rel}"))
        return copied

    def artifacts(self) -> list[str]:
        found: list[str] = []
        for item in sorted(self.path.rglob("*")):
            if item.is_symlink() or not item.is_file():
                continue
            rel = item.relative_to(self.path).as_posix()
            if rel in ("result.json", "summary.md", "runner.log"):
                continue
            found.append(rel)
        return found

    def write_summary(self, result: dict[str, Any]) -> None:
        lines = [
            f"# {result['experimentId']} / {result['attemptId']}",
            "",
            f"- status: **{result['status'].upper()}**",
            f"- arch: `{result['arch']}`",
            f"- evidence class: `{result['functional']['evidenceClass']}`",
            f"- venue: `{result['venue']['name']}` ({result['venue']['kind']}, {result['venue']['nativeArch']})",
            f"- namespace: `{result['namespace']['name']}`",
            f"- started: {result['startedAt']}",
            f"- finished: {result['finishedAt']}",
        ]
        if result.get("blocker"):
            lines += [f"- blocker: `{result['blocker']['name']}` — {result['blocker'].get('reason', '')}"]
        lines += ["", "## Functional assertions", ""]
        for assertion in result["functional"]["assertions"]:
            lines.append(f"- [{assertion['status']}] `{assertion['id']}` — {assertion['detail']}")
        lines += ["", "## Required legs", ""]
        for leg in result["requiredLegs"]:
            lines.append(f"- [{leg['status']}] `{leg['name']}` — {leg['detail']}")
        lines += ["", "## Benchmarks (separate from functional verdict)", ""]
        if result["benchmarks"]:
            for bench in result["benchmarks"]:
                lines.append(
                    f"- `{bench['metric']}`: measured={bench['measured']} {bench['unit']} "
                    f"target={bench['target']} approved={bench['venueBudgetApproved']} status={bench['status']}"
                )
        else:
            lines.append("- none recorded")
        lines += ["", "## Limitations", ""]
        if result["limitations"]:
            lines += [f"- {item}" for item in result["limitations"]]
        else:
            lines.append("- none")
        lines += ["", "## Artifacts", ""]
        for artifact in result["artifacts"]:
            lines.append(f"- `{artifact}`")
        self.write_text("summary.md", "\n".join(lines) + "\n")

    def finish(self, result: dict[str, Any]) -> dict[str, Any]:
        result = dict(result)
        result["artifacts"] = self.artifacts()
        errors = validate_result(result)
        if errors:
            raise EvidenceError("result failed contract validation: " + "; ".join(errors))
        self.write_json("result.json", result, kind="result")
        self.write_summary(result)
        self.log(f"attempt finished status={result['status']}")
        return result


def _normalize_suite_row(row: Mapping[str, Any] | Sequence[Any]) -> dict[str, str]:
    if isinstance(row, Mapping):
        def cell(*keys: str) -> str:
            value: Any = ""
            for key in keys:
                if key in row and row[key] is not None:
                    value = row[key]
                    break
            return _TABLE_SAFE.sub(" ", str(value))

        normalized = {
            "attempt": cell("attempt"),
            "member": cell("member"),
            "status": cell("status").strip().lower(),
            "result_dir": cell("result_dir", "resultPath", "result_path"),
            "detail": cell("detail", "blocker"),
        }
    else:
        values = list(row)
        if len(values) < 3:
            raise EvidenceError(f"suite row needs at least attempt/member/status: {row!r}")
        padded = values + [""] * (5 - len(values))
        normalized = {
            "attempt": _TABLE_SAFE.sub(" ", str(padded[0] or "")),
            "member": _TABLE_SAFE.sub(" ", str(padded[1] or "")),
            "status": _TABLE_SAFE.sub(" ", str(padded[2] or "")).strip().lower(),
            "result_dir": _TABLE_SAFE.sub(" ", str(padded[3] or "")),
            "detail": _TABLE_SAFE.sub(" ", str(padded[4] or "")),
        }
    if not normalized["member"]:
        raise EvidenceError("suite row requires a nonempty member")
    if normalized["status"] not in ("green", "red", "blocked", "error"):
        raise EvidenceError(f"suite row status is not a terminal result status: {normalized['status']!r}")
    return normalized


def write_suite_summary(
    directory: Path | str,
    suite_id: str,
    rows: Iterable[Mapping[str, Any] | Sequence[Any]],
) -> dict[str, Any]:
    """Write ordered summary.tsv/summary.md; any non-green member or empty selection is nonzero."""
    _safe_component(suite_id, "suite id")
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    normalized = [_normalize_suite_row(row) for row in rows]
    failed = [row for row in normalized if row["status"] != "green"]
    if not normalized:
        status = "blocked"
        exit_code = 2
    elif failed:
        status = "red"
        exit_code = 1
    else:
        status = "green"
        exit_code = 0

    header = ["attempt", "member", "status", "result_dir", "detail"]
    tsv_lines = ["\t".join(header)]
    for row in normalized:
        tsv_lines.append("\t".join(row[column] for column in header))
    _atomic_write_text(directory / "summary.tsv", "\n".join(tsv_lines) + "\n")

    md_lines = [
        f"# Suite {suite_id}",
        "",
        f"- status: **{status.upper()}**",
        f"- members: {len(normalized)}",
        f"- failed: {len(failed)}",
        f"- exit code: {exit_code}",
        "",
        "| attempt | member | status | result_dir | detail |",
        "|---|---|---|---|---|",
    ]
    for row in normalized:
        cells = [row[column].replace("|", "\\|") for column in header]
        md_lines.append("| " + " | ".join(cells) + " |")
    if not normalized:
        md_lines.append("")
        md_lines.append("Empty selection is blocked; a suite may never report GREEN with no members.")
    _atomic_write_text(directory / "summary.md", "\n".join(md_lines) + "\n")
    return {
        "suiteId": suite_id,
        "directory": str(directory),
        "status": status,
        "exitCode": exit_code,
        "exit_code": exit_code,
        "members": len(normalized),
        "failed": len(failed),
        "rows": normalized,
        "summaryTsv": str(directory / "summary.tsv"),
        "summaryMd": str(directory / "summary.md"),
    }


class SuiteEvidence:
    """Optional small wrapper that owns one suite run directory and its ordered rows."""

    def __init__(self, root: Path | str, suite_id: str, run_id: str):
        self.suite_id = _safe_component(suite_id, "suite id")
        self.run_id = _safe_component(run_id, "run id")
        self.directory = Path(root) / self.suite_id / self.run_id
        validate_owned_run_dir(self.directory)
        if self.directory.is_symlink() or self.directory.exists():
            raise EvidenceError(f"suite run directory already exists: {self.directory}")
        self.directory.mkdir(parents=True)
        self.rows: list[dict[str, Any]] = []
        self._summary: dict[str, Any] | None = None

    def add(self, attempt: str, member: str, status: str, result_dir: str = "", detail: str = "") -> None:
        self.rows.append(
            {
                "attempt": attempt,
                "member": member,
                "status": status,
                "result_dir": result_dir,
                "detail": detail,
            }
        )
        self._summary = None

    def write(self) -> dict[str, Any]:
        self._summary = write_suite_summary(self.directory, self.suite_id, self.rows)
        return self._summary

    @property
    def exit_code(self) -> int:
        summary = self._summary or self.write()
        return int(summary["exitCode"])

    @property
    def status(self) -> str:
        summary = self._summary or self.write()
        return str(summary["status"])
