#!/usr/bin/env python3
"""Host runner CLI and mm router for the unified minimega experiments."""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import platform
import re
import secrets
import sys
import traceback
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[3]))

from gates.minimega.runner import RUNNER_VERSION
from gates.minimega.runner.contracts import CLI_VERSION, validate_invocation
from gates.minimega.runner.driver import DriverContext, make_blocked_result
from gates.minimega.runner.evidence import AttemptEvidence, EvidenceError, utc_now
from gates.minimega.runner import lifecycle
from gates.minimega.runner.plan import PlanError, evaluate_plan, repo_root
from gates.minimega.runner.registry import (
    ARCHES,
    SelectionError,
    capability_blockers,
    dependency_blocker,
    experiment_map,
    implementation_blocker,
    load_registry,
    load_suites,
    resolve_driver,
    suite_map,
    suite_members,
    validate_selection,
)
from gates.minimega.runner.venue import VenueConfig, VenueError, resolve_venue

APP_NAMES = {"mm", "mm-list", "mm-doctor", "mm-plan"}


def default_arch() -> str:
    machine = platform.machine().lower()
    if machine in ("arm64", "aarch64"):
        return "aarch64"
    if machine in ("x86_64", "amd64"):
        return "x86_64"
    return "aarch64"


def _slug(text: str) -> str:
    return re.sub(r"[^A-Za-z0-9._-]", "-", text)


def _venue_config(spec: str | None) -> VenueConfig | None:
    if not spec:
        return None
    if spec.startswith("lima:"):
        return VenueConfig(kind="lima", target=spec[5:])
    if spec.startswith("ssh:"):
        return VenueConfig(kind="ssh", target=spec[4:])
    if spec == "local":
        return VenueConfig(kind="local")
    if spec == "auto":
        return VenueConfig(kind="auto")
    raise SelectionError("venue_invalid", spec)


def normalized_invocation(
    *,
    command: str,
    selector: str,
    arch: str,
    attempts: int,
    experiment_id: str | None = None,
    suite_id: str | None = None,
    dry_run: bool = False,
    plan: bool = False,
    two_x: bool | None = None,
    venue_spec: str | None = None,
    run_dir: str | None = None,
    output: str = "json",
) -> dict[str, Any]:
    invocation: dict[str, Any] = {
        "schemaVersion": CLI_VERSION,
        "command": command,
        "selector": selector,
        "arch": arch,
        "attempts": attempts,
        "dryRun": dry_run,
        "plan": plan,
        "outputFormat": output,
    }
    if two_x is not None:
        invocation["twoX"] = two_x
    elif command in ("run", "suite"):
        invocation["twoX"] = attempts == 2
    if experiment_id:
        invocation["experimentId"] = experiment_id
    if suite_id:
        invocation["suiteId"] = suite_id
    if venue_spec:
        if venue_spec.startswith("lima:"):
            invocation["venue"] = {"kind": "lima", "target": venue_spec[5:]}
        elif venue_spec.startswith("ssh:"):
            invocation["venue"] = {"kind": "ssh", "target": venue_spec[4:]}
        elif venue_spec in ("local", "auto"):
            invocation["venue"] = {"kind": venue_spec}
        else:
            invocation["venue"] = {"kind": venue_spec}
    if run_dir:
        invocation["runDir"] = run_dir
    errors = validate_invocation(invocation)
    if errors:
        raise SelectionError("invalid_invocation", "; ".join(errors))
    return invocation


def _fixed_attempts(cli_attempts: int | None) -> int:
    fixed = os.environ.get("R9_MM_FIXED_ATTEMPTS")
    if fixed is not None:
        if fixed not in ("1", "2"):
            raise SelectionError("invalid_fixed_attempts", fixed)
        if cli_attempts is not None and cli_attempts != int(fixed):
            raise SelectionError("attempts_mismatch", f"wrapper requires {fixed}, got {cli_attempts}")
        return int(fixed)
    value = 1 if cli_attempts is None else cli_attempts
    if value not in (1, 2):
        raise SelectionError("attempts_invalid", str(value))
    return value


def _fresh_run_id(experiment_id: str, arch: str, attempt: int) -> str:
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    return f"{stamp}-{arch}-a{attempt}-{secrets.token_hex(3)}"


def _make_namespace(run_id: str, experiment_id: str) -> str:
    shortcut = _slug(experiment_id.split(".")[-1])[:20]
    token = secrets.token_hex(3)
    return f"mm-{shortcut}-{token}"


def _write_evidence_result(evidence: AttemptEvidence, result: dict[str, Any]) -> dict[str, Any]:
    return evidence.finish(result)


def _error_result(
    *,
    entry: dict[str, Any],
    arch: str,
    attempt_id: str,
    venue_summary: dict[str, Any],
    detail: str,
    namespace: str,
    repo: Path,
    blocker_name: str = "runner_error",
) -> dict[str, Any]:
    result = make_blocked_result(
        entry=entry,
        arch=arch,
        attempt_id=attempt_id,
        venue_summary=venue_summary,
        blocker=blocker_name,
        reason=detail,
        namespace=namespace,
        repo=repo,
    )
    result["status"] = "error"
    result["functional"]["passed"] = False
    result["functional"]["assertions"] = [
        {"id": item["id"], "status": "fail", "detail": detail}
        for item in entry.get("assertions", [])
    ] or [{"id": "runner.error", "status": "fail", "detail": detail}]
    result["requiredLegs"] = [{"name": "runner.execution", "status": "fail", "detail": detail}]
    result["blocker"] = None
    return result


def _load_driver(path: Path, repo: Path):
    if str(repo) not in sys.path:
        sys.path.insert(0, str(repo))
    module_name = f"minimega_driver_{_slug(path.parent.name)}_{secrets.token_hex(3)}"
    spec = importlib.util.spec_from_file_location(module_name, path)
    if spec is None or spec.loader is None:
        raise ImportError(f"cannot load driver {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[module_name] = module
    spec.loader.exec_module(module)
    if not hasattr(module, "run"):
        raise AttributeError(f"{path} has no run(ctx)")
    return module


def run_single_attempt(
    *,
    entry: dict[str, Any],
    arch: str,
    attempt_id: str,
    run_id: str,
    namespace: str,
    evidence_root: Path,
    venue_config: VenueConfig | None,
    repo: Path,
    registry: dict[str, Any],
) -> tuple[dict[str, Any], Path]:
    evidence = AttemptEvidence(evidence_root, entry["id"], run_id)
    started = utc_now()
    evidence.write_json(
        "experiment.json",
        {
            "id": entry["id"],
            "appName": entry.get("appName"),
            "title": entry.get("title"),
            "arch": arch,
            "attemptId": attempt_id,
            "runId": run_id,
            "namespace": namespace,
            "startedAt": started,
            "runnerVersion": RUNNER_VERSION,
        },
    )
    fallback_kind = (
        venue_config.kind
        if venue_config and venue_config.kind in ("lima", "ssh", "local")
        else ("lima" if arch == "aarch64" and platform.system() == "Darwin" else "local")
    )
    venue_summary = {
        "name": f"unresolved:{arch}",
        "kind": fallback_kind,
        "nativeArch": arch,
        "capabilities": [],
    }
    result: dict[str, Any]
    try:
        blocker = implementation_blocker(entry)
        if blocker:
            result = make_blocked_result(
                entry=entry,
                arch=arch,
                attempt_id=attempt_id,
                venue_summary=venue_summary,
                blocker=blocker,
                reason=f"registry implementation status is {entry.get('implementation', {}).get('status')}",
                namespace=namespace,
                repo=repo,
                started_at=started,
            )
            return _write_evidence_result(evidence, result), evidence.path
        dep = dependency_blocker(entry, registry)
        if dep:
            result = make_blocked_result(
                entry=entry,
                arch=arch,
                attempt_id=attempt_id,
                venue_summary=venue_summary,
                blocker=dep,
                reason=f"dependency not green: {dep}",
                namespace=namespace,
                repo=repo,
                started_at=started,
            )
            return _write_evidence_result(evidence, result), evidence.path

        # Venue/doctor preflight; missing capabilities fail by name.
        try:
            venue = resolve_venue(arch, venue_config)
        except VenueError as exc:
            venue_summary = {
                "name": exc.detail or arch,
                "kind": venue_config.kind if venue_config else "auto",
                "nativeArch": arch,
                "capabilities": [],
            }
            result = make_blocked_result(
                entry=entry,
                arch=arch,
                attempt_id=attempt_id,
                venue_summary=venue_summary,
                blocker=exc.name,
                reason=str(exc),
                namespace=namespace,
                repo=repo,
                started_at=started,
            )
            return _write_evidence_result(evidence, result), evidence.path
        from gates.minimega.runner.doctor import run_doctor

        doctor = run_doctor(
            arch,
            entries=[entry],
            venue_config=venue_config,
            repo=repo,
        )
        venue_summary = doctor["venue"]
        if doctor["status"] != "pass":
            blocker = doctor["missing"][0] if doctor["missing"] else "capability_missing:required"
            result = make_blocked_result(
                entry=entry,
                arch=arch,
                attempt_id=attempt_id,
                venue_summary=venue_summary,
                blocker=blocker,
                reason=f"preflight missing: {', '.join(doctor['missing'])}",
                namespace=namespace,
                repo=repo,
                started_at=started,
            )
            evidence.write_json("images.json", {"images": [], "planned": False, "venue": venue_summary})
            return _write_evidence_result(evidence, result), evidence.path
        venue._capabilities = doctor["observedCapabilities"]  # type: ignore[attr-defined]
        venue_summary = {
            "name": venue.name,
            "kind": venue.kind,
            "nativeArch": venue.native_arch,
            "capabilities": doctor["observedCapabilities"] or ["native-minimega"],
        }

        driver_path = resolve_driver(entry, repo)
        if driver_path is None:
            result = make_blocked_result(
                entry=entry,
                arch=arch,
                attempt_id=attempt_id,
                venue_summary=venue_summary,
                blocker=f"driver_missing:{entry['id']}",
                reason=f"no driver.py next to {entry.get('definition')}",
                namespace=namespace,
                repo=repo,
                started_at=started,
            )
            return _write_evidence_result(evidence, result), evidence.path

        try:
            plan = evaluate_plan(entry["id"], arch, repo=repo)
        except PlanError as exc:
            result = make_blocked_result(
                entry=entry,
                arch=arch,
                attempt_id=attempt_id,
                venue_summary=venue_summary,
                blocker=exc.name,
                reason=str(exc),
                namespace=namespace,
                repo=repo,
                started_at=started,
            )
            return _write_evidence_result(evidence, result), evidence.path

        from gates.minimega.runner.cc import CcClient, CcError

        cc = CcClient(venue, namespace, evidence)
        materialized = None
        cleanup_report = None
        try:
            materialized = lifecycle.materialize(
                venue,
                plan,
                run_id,
                namespace,
                evidence=evidence,
                repo=repo,
            )
            lifecycle.launch(venue, plan, materialized)
            nodes = [node["name"] for node in plan["nodes"]]
            cc.wait_ready(nodes, timeout=min(600.0, float(entry.get("timeoutSec", 600))))
            driver = _load_driver(driver_path, repo)
            ctx = DriverContext(
                entry=entry,
                arch=arch,
                attempt_id=attempt_id,
                run_id=run_id,
                namespace=namespace,
                venue=venue,
                evidence=evidence,
                plan=plan,
                cc=cc,
                repo=repo,
            )
            ctx.started_at = started
            try:
                driver.run(ctx)
            except Exception as exc:  # noqa: BLE001 - driver failures become evidence
                detail = f"{type(exc).__name__}: {exc}"
                evidence.log("driver exception:\n" + traceback.format_exc())
                ctx.assertion("runner.driver_exception", False, detail)
                ctx.leg("driver", "fail", detail)
            result = ctx.finalize(default_namespace=namespace)
            if materialized is not None:
                disks = [
                    {
                        "node": disk.get("node", ""),
                        "path": disk.get("path", ""),
                        "writable": True,
                        "owned": True,
                    }
                    for disk in (getattr(materialized, "disks", []) or [])
                    if isinstance(disk, dict)
                ]
                if disks:
                    result["disks"] = disks
        except CcError as exc:
            result = _error_result(
                entry=entry,
                arch=arch,
                attempt_id=attempt_id,
                venue_summary=venue_summary,
                detail=f"{exc.name}: {exc}",
                namespace=namespace,
                repo=repo,
            )
        except VenueError as exc:
            result = make_blocked_result(
                entry=entry,
                arch=arch,
                attempt_id=attempt_id,
                venue_summary=venue_summary,
                blocker=exc.name,
                reason=str(exc),
                namespace=namespace,
                repo=repo,
                started_at=started,
            )
        except lifecycle.LifecycleError as exc:
            result = make_blocked_result(
                entry=entry,
                arch=arch,
                attempt_id=attempt_id,
                venue_summary=venue_summary,
                blocker=exc.name,
                reason=str(exc),
                namespace=namespace,
                repo=repo,
                started_at=started,
            )
        except Exception as exc:  # noqa: BLE001
            evidence.log("runner exception:\n" + traceback.format_exc())
            result = _error_result(
                entry=entry,
                arch=arch,
                attempt_id=attempt_id,
                venue_summary=venue_summary,
                detail=f"{type(exc).__name__}: {exc}",
                namespace=namespace,
                repo=repo,
            )
        finally:
            if materialized is not None:
                try:
                    lifecycle.collect_artifacts(venue, materialized, evidence)
                except Exception as exc:  # noqa: BLE001
                    evidence.log(f"artifact collection failed: {type(exc).__name__}: {exc}")
                try:
                    cleanup_report = lifecycle.cleanup(venue, materialized)
                except Exception as exc:  # noqa: BLE001
                    cleanup_report = {"ok": False, "errors": [str(exc)]}
                if cleanup_report is not None and not cleanup_report.get("ok", True):
                    if "result" in locals():
                        result.setdefault("requiredLegs", []).append(
                            {
                                "name": "cleanup",
                                "status": "fail",
                                "detail": "; ".join(cleanup_report.get("errors", ["cleanup failed"])),
                            }
                        )
                        if result.get("status") == "green":
                            result["status"] = "red"
                            result["functional"]["passed"] = False
                        result["limitations"].append("owned namespace cleanup reported errors")
        return _write_evidence_result(evidence, result), evidence.path
    except SelectionError as exc:
        result = make_blocked_result(
            entry=entry,
            arch=arch,
            attempt_id=attempt_id,
            venue_summary=venue_summary,
            blocker=exc.name,
            reason=str(exc),
            namespace=namespace,
            repo=repo,
            started_at=started,
        )
        return _write_evidence_result(evidence, result), evidence.path
    except Exception as exc:  # noqa: BLE001
        evidence.log("outer runner exception:\n" + traceback.format_exc())
        result = _error_result(
            entry=entry,
            arch=arch,
            attempt_id=attempt_id,
            venue_summary=venue_summary,
            detail=f"{type(exc).__name__}: {exc}",
            namespace=namespace,
            repo=repo,
        )
        return _write_evidence_result(evidence, result), evidence.path


def _print_results(results: list[dict[str, Any]], result_paths: list[Path], output: str) -> None:
    if output == "json":
        print(
            json.dumps(
                {
                    "runnerVersion": RUNNER_VERSION,
                    "results": [
                        {"result": item, "resultPath": str(path)} for item, path in zip(results, result_paths)
                    ],
                },
                indent=2,
                sort_keys=True,
            )
        )
    else:
        for item, path in zip(results, result_paths):
            blocker = (item.get("blocker") or {}).get("name", "-")
            print(
                f"{item['experimentId']}\t{item['attemptId']}\t{item['arch']}\t"
                f"{item['status']}\t{blocker}\t{path}"
            )


def command_run(args: argparse.Namespace) -> int:
    repo = repo_root()
    registry = load_registry(getattr(args, "registry", None), repo=repo)
    suites = load_suites(getattr(args, "suites", None), repo=repo)
    arch = args.arch or default_arch()
    attempts = _fixed_attempts(args.attempts)
    entries = validate_selection(registry, suites, experiment_id=args.experiment, arch=arch)
    invocation = normalized_invocation(
        command="run",
        selector=args.experiment,
        arch=arch,
        attempts=attempts,
        experiment_id=args.experiment,
        dry_run=False,
        plan=False,
        venue_spec=args.venue,
        run_dir=args.run_dir,
        output=args.output,
    )
    del invocation
    try:
        venue_config = _venue_config(args.venue)
    except SelectionError as exc:
        print(json.dumps({"status": "blocked", "blocker": exc.name, "detail": str(exc)}))
        return 1
    evidence_root = Path(args.evidence_root or os.environ.get("R9_MM_EVIDENCE_ROOT", "target/minimega")).resolve()
    results: list[dict[str, Any]] = []
    paths: list[Path] = []
    entry = entries[0]
    for attempt in range(1, attempts + 1):
        run_id = _fresh_run_id(entry["id"], arch, attempt)
        attempt_id = f"a{attempt}-{run_id}"
        namespace = _make_namespace(run_id, entry["id"])
        result, path = run_single_attempt(
            entry=entry,
            arch=arch,
            attempt_id=attempt_id,
            run_id=run_id,
            namespace=namespace,
            evidence_root=evidence_root,
            venue_config=venue_config,
            repo=repo,
            registry=registry,
        )
        results.append(result)
        paths.append(path)
        print(f"== {entry['id']} attempt {attempt}/{attempts}: {result['status']} ({path})", file=sys.stderr)
    _print_results(results, paths, args.output)
    if attempts == 2 and len(results) == 2:
        consecutive_green = all(item.get("status") == "green" for item in results)
        print(
            f"== {entry['id']} -2x: {'GREEN' if consecutive_green else 'RED'} "
            f"({sum(1 for item in results if item.get('status') == 'green')}/2 attempts green)",
            file=sys.stderr,
        )
    return 0 if all(item.get("status") == "green" for item in results) else 1


def _suite_summary(directory: Path, suite: str, rows: list[dict[str, Any]]) -> dict[str, Any]:
    from gates.minimega.runner.evidence import write_suite_summary

    return write_suite_summary(directory, suite, rows)


def command_suite(args: argparse.Namespace) -> int:
    repo = repo_root()
    registry = load_registry(getattr(args, "registry", None), repo=repo)
    suites = load_suites(getattr(args, "suites", None), repo=repo)
    arch = args.arch or default_arch()
    attempts = _fixed_attempts(args.attempts)
    entries = validate_selection(registry, suites, suite_id=args.suite, arch=arch)
    normalized_invocation(
        command="suite",
        selector=args.suite,
        arch=arch,
        attempts=attempts,
        suite_id=args.suite,
        venue_spec=args.venue,
        output=args.output,
    )
    members = suite_members(suites, args.suite)
    if not members or not entries:
        raise SelectionError("empty_suite", args.suite)
    venue_config = _venue_config(args.venue)
    evidence_root = Path(args.evidence_root or os.environ.get("R9_MM_EVIDENCE_ROOT", "target/minimega")).resolve()
    suite_run = f"{datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ')}-{arch}-{secrets.token_hex(3)}"
    suite_dir = evidence_root / "suites" / _slug(args.suite) / suite_run
    rows: list[dict[str, Any]] = []
    for attempt in range(1, attempts + 1):
        for index, entry in enumerate(entries, start=1):
            run_id = _fresh_run_id(entry["id"], arch, attempt)
            attempt_id = f"suite-{attempt}-m{index}-{run_id}"
            namespace = _make_namespace(run_id, entry["id"])
            result, path = run_single_attempt(
                entry=entry,
                arch=arch,
                attempt_id=attempt_id,
                run_id=run_id,
                namespace=namespace,
                evidence_root=evidence_root,
                venue_config=venue_config,
                repo=repo,
                registry=registry,
            )
            rows.append(
                {
                    "attempt": attempt,
                    "member": entry["id"],
                    "status": result["status"],
                    "blocker": (result.get("blocker") or {}).get("name", "-"),
                    "resultPath": str(path),
                }
            )
            print(
                f"== suite {args.suite} attempt {attempt}/{attempts} {index}/{len(entries)} "
                f"{entry['id']}: {result['status']} ({path})",
                file=sys.stderr,
            )
    summary = _suite_summary(suite_dir, args.suite, rows)
    status = str(summary.get("status", "red"))
    if args.output == "json":
        print(
            json.dumps(
                {
                    "suite": args.suite,
                    "arch": arch,
                    "attempts": attempts,
                    "status": status,
                    "rows": rows,
                    "summary": str(suite_dir),
                },
                indent=2,
                sort_keys=True,
            )
        )
    else:
        print(f"suite\t{args.suite}\t{arch}\t{status}\t{suite_dir}")
    return int(summary.get("exitCode", summary.get("exit_code", 0 if status == "green" else 1)))


def _render_plan_mm(repo: Path, plan_path: Path, out_path: Path, arch: str) -> None:
    renderer = repo / "gates/minimega/mm/render.py"
    if not renderer.is_file():
        renderer = repo / "gates/minimega/mm/render.py"
    if not renderer.is_file():
        raise PlanError("renderer_missing", str(renderer))
    qemu = f"/usr/bin/qemu-system-{arch}"
    import subprocess

    proc = subprocess.run(
        [
            sys.executable,
            str(renderer),
            "--plan",
            str(plan_path),
            "--out",
            str(out_path),
            "--run-id",
            "plan-dryrun",
            "--namespace",
            "mm-plan-dryrun",
            "--venue-root",
            "/run/minimega",
            "--qemu-system",
            qemu,
        ],
        cwd=str(repo),
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if proc.returncode != 0:
        raise PlanError("plan_render_failed", (proc.stderr or proc.stdout).strip()[-1200:])
    text = out_path.read_text(encoding="utf-8")
    if not text.strip():
        raise PlanError("plan_render_empty", str(out_path))
    forbidden = re.compile(r"(^|[\s;])clear\s+(all|vm\s+config|namespace\s+all)([\s;]|$)", re.IGNORECASE)
    if forbidden.search(text):
        raise PlanError("plan_global_clear_forbidden", "rendered .mm contains a forbidden clear command")


def command_plan(args: argparse.Namespace) -> int:
    repo = repo_root()
    registry = load_registry(getattr(args, "registry", None), repo=repo)
    suites = load_suites(getattr(args, "suites", None), repo=repo)
    arch = args.arch or default_arch()
    entries_map = experiment_map(registry)
    suites_map = suite_map(suites)
    if args.selector in entries_map:
        experiment_id, suite_id, entries = args.selector, None, [entries_map[args.selector]]
    elif args.selector in suites_map:
        experiment_id, suite_id = None, args.selector
        entries = validate_selection(registry, suites, suite_id=args.selector, arch=arch)
    else:
        raise SelectionError("unknown_selection", args.selector)
    if arch not in ARCHES:
        raise SelectionError("unsupported_arch", arch)
    normalized_invocation(
        command="plan",
        selector=args.selector,
        arch=arch,
        attempts=1,
        experiment_id=experiment_id,
        suite_id=suite_id,
        dry_run=True,
        plan=True,
        output=args.output,
    )
    out_root = Path(
        args.out_dir
        or os.path.join("target", "minimega", "plans", _slug(args.selector), arch)
    ).resolve()
    out_root.mkdir(parents=True, exist_ok=True)
    plans: list[dict[str, Any]] = []
    for entry in entries:
        plan = evaluate_plan(entry["id"], arch, repo=repo)
        target = out_root / entry["appName"]
        target.mkdir(parents=True, exist_ok=True)
        plan_path = target / "plan.json"
        plan_path.write_text(json.dumps(plan, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        mm_path = target / "topology.mm"
        _render_plan_mm(repo, plan_path, mm_path, arch)
        plans.append(
            {
                "experimentId": entry["id"],
                "plan": str(plan_path),
                "mm": str(mm_path),
                "nodes": [node["name"] for node in plan["nodes"]],
            }
        )
        print(f"== plan {entry['id']} ({arch}): {plan_path} {mm_path}", file=sys.stderr)
    if args.output == "json":
        print(json.dumps({"arch": arch, "selector": args.selector, "plans": plans}, indent=2, sort_keys=True))
    else:
        for item in plans:
            print(f"{item['experimentId']}\t{arch}\t{item['plan']}\t{item['mm']}")
    return 0


def command_list(args: argparse.Namespace) -> int:
    repo = repo_root()
    registry = load_registry(getattr(args, "registry", None), repo=repo)
    suites = load_suites(getattr(args, "suites", None), repo=repo)
    normalized_invocation(
        command="list",
        selector="all",
        arch=default_arch(),
        attempts=1,
        dry_run=True,
        plan=False,
        output=args.output,
    )
    if args.output == "json":
        print(
            json.dumps(
                {
                    "schemaVersion": RUNNER_VERSION,
                    "experiments": registry["experiments"],
                    "suites": suites["suites"],
                },
                indent=2,
                sort_keys=True,
            )
        )
    else:
        print("id\tapp\tsuites\tstatus\tarchitectures\trequiredNodes\tcapabilities")
        for entry in registry["experiments"]:
            print(
                "\t".join(
                    [
                        entry["id"],
                        entry["appName"],
                        ",".join(entry.get("suites", [])),
                        entry.get("implementation", {}).get("status", ""),
                        ",".join(entry.get("architectures", [])),
                        ",".join(entry.get("requiredNodes", [])),
                        ",".join(entry.get("capabilities", [])),
                    ]
                )
            )
        print("\nsuite\tmembers\tapp\tumbrella")
        for name in suites.get("suiteOrder", sorted(suites["suites"])):
            item = suites["suites"][name]
            print(
                "\t".join(
                    [
                        name,
                        str(len(item.get("members", []))),
                        item.get("appName", ""),
                        "true" if item.get("umbrella") else "false",
                    ]
                )
            )
    return 0


def command_doctor(args: argparse.Namespace) -> int:
    repo = repo_root()
    registry = load_registry(getattr(args, "registry", None), repo=repo)
    suites = load_suites(getattr(args, "suites", None), repo=repo)
    arch = args.arch or default_arch()
    entries: list[dict[str, Any]] = []
    if args.experiment:
        entries = validate_selection(registry, suites, experiment_id=args.experiment, arch=arch)
    elif args.suite:
        entries = validate_selection(registry, suites, suite_id=args.suite, arch=arch)
    normalized_invocation(
        command="doctor",
        selector=args.experiment or args.suite or "all",
        arch=arch,
        attempts=1,
        dry_run=True,
        plan=False,
        venue_spec=args.venue,
        output=args.output,
    )
    try:
        venue_config = _venue_config(args.venue)
    except SelectionError as exc:
        print(json.dumps({"schemaVersion": "minimega.doctor.v1", "arch": arch, "status": "blocked", "missing": [exc.name]}))
        return 1
    from gates.minimega.runner.doctor import format_doctor_text, run_doctor

    result = run_doctor(arch, entries=entries, required=args.require, venue_config=venue_config, repo=repo)
    if args.output == "json":
        print(json.dumps(result, indent=2, sort_keys=True))
    else:
        print(format_doctor_text(result))
    return 0 if result["status"] == "pass" else 1


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="mm")
    sub = parser.add_subparsers(dest="command", required=True)

    def add_common(p: argparse.ArgumentParser) -> None:
        p.add_argument("--arch", choices=list(ARCHES), default=None)
        p.add_argument("--venue", default=None, help="auto|local|lima:<instance>|ssh:<host>")
        p.add_argument("--evidence-root", default=None)
        p.add_argument("--output", choices=["json", "tsv"], default="json")
        p.add_argument("--registry", default=None)
        p.add_argument("--suites", default=None)

    run = sub.add_parser("run")
    run.add_argument("experiment")
    run.add_argument("--attempts", type=int, default=None)
    run.add_argument("--run-dir", default=None)
    add_common(run)
    run.set_defaults(func=command_run)

    suite = sub.add_parser("suite")
    suite.add_argument("suite")
    suite.add_argument("--attempts", type=int, default=None)
    add_common(suite)
    suite.set_defaults(func=command_suite)

    plan = sub.add_parser("plan")
    plan.add_argument("selector")
    plan.add_argument("--out-dir", default=None)
    add_common(plan)
    plan.set_defaults(func=command_plan)

    listing = sub.add_parser("list")
    add_common(listing)
    listing.set_defaults(func=command_list)

    doctor = sub.add_parser("doctor")
    doctor.add_argument("--experiment", default=None)
    doctor.add_argument("--suite", default=None)
    doctor.add_argument("--require", action="append", default=[])
    add_common(doctor)
    doctor.set_defaults(func=command_doctor)
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return int(args.func(args))
    except SelectionError as exc:
        print(json.dumps({"status": "blocked", "blocker": exc.name, "detail": exc.detail}), file=sys.stderr)
        return 1
    except PlanError as exc:
        print(json.dumps({"status": "blocked", "blocker": exc.name, "detail": exc.detail}), file=sys.stderr)
        return 1
    except VenueError as exc:
        print(json.dumps({"status": "blocked", "blocker": exc.name, "detail": exc.detail}), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
