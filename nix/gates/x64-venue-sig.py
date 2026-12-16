#!/usr/bin/env python3
# H16: reduce x64 composed-gate logs to failure signatures and classify each failure as venue vs code.
#
# usage:
#   x64-venue-sig.py sig LOG...                       print each log's signature (JSON)
#   x64-venue-sig.py baseline --out FILE SPEC...      SPEC = label=ref=tree=venue=dir[=prefix]; dir holds gate-<gate>.log
#   x64-venue-sig.py report --run-root DIR [--baseline FILE] [--json FILE]
#                                                     classification table (markdown) for x64-venue-check.sh output
#
# Stdlib only; safe under `python3 -I`.

import argparse
import json
import os
import re
import sys

GATES = ("smoke-smp1", "net-smoke", "auth", "tier1")
ACCELS = ("kvm", "kvm-qemu64", "tcg")

DRIVER_PREFIX = {
    "smoke-r9-x64": "smoke-smp1",
    "smoke-r9-net-x64": "net-smoke",
    "smoke-r9-auth-x64": "auth",
    "tier1-r9-x64": "tier1",
}
PREFIX_RE = re.compile(r"(?:^|(?<=[^A-Za-z0-9/-]))(smoke-r9-x64|smoke-r9-net-x64|smoke-r9-auth-x64|tier1-r9-x64): (.*)$")
STAGE_OK_RE = re.compile(r"(?:stage|feed) ok — (\S+)")

# Driver failure lines, most specific first: (kind, regex, stage group or None).
FAIL_RULES = (
    ("timeout", re.compile(r"TIMEOUT at stage: (\S+)"), 1),
    ("timeout", re.compile(r"TIMEOUT at stages \(any order\): (.+)$"), 1),
    ("eof", re.compile(r"qemu exited \(EOF\) at (?:feed )?stage: (\S+)"), 1),
    ("eof", re.compile(r"qemu exited \(EOF\) in a token set"), None),
    ("panic", re.compile(r"kernel panic marker on the wire"), None),
    ("explicit-fail", re.compile(r"FAIL \((\S+)\) — "), 1),
    ("explicit-fail", re.compile(r"FAILED at stage: (\S+)"), 1),
    ("explicit-fail", re.compile(r"a fixture printed netip: FAIL"), None),
    ("explicit-fail", re.compile(r"cpurc printed a FAIL marker"), None),
    ("post-pass", re.compile(r"post-pass FAILED — (.+)$"), 1),
    ("explicit-fail", re.compile(r"(?:FAILED|VIOLATED|absent|missing|PRESENT|present in the)"), None),
)

# Guest markers that name the failing leg on the wire.
GUEST_FAIL_RES = (
    ("netip", re.compile(r"netip: FAIL (\S+)")),
    ("cpurc", re.compile(r"cpurc: FAIL (\S+)")),
    ("auth", re.compile(r"AUTH-FAIL[: ]+(\S+)")),
    ("mesh", re.compile(r"mesh: (bootstrap refused|mount did not complete)")),
    ("t1", re.compile(r"\bT1-FAIL (\S+)")),
)

# Cause lines worth carrying into the signature (name -> regex).
CAUSES = (
    ("dhcp-recv-timeout", re.compile(r"dhcp recv: timeout")),
    ("unknown-tool", re.compile(r"unknown tool")),
    ("not-an-elf", re.compile(r"not an ELF or Plan 9 a\.out")),
    ("cant-exec", re.compile(r"can't exec")),
    ("fpprobe-bad", re.compile(r"fpprobe: BAD")),
    ("stack-spoof", re.compile(r"bad note stack")),
    ("nvram-prompt", re.compile(r"nvram.*(?:password|getpass)", re.I)),
    ("stash-overflow", re.compile(r"MODSTASHMAX|module stash length")),
    ("kernel-panic", re.compile(r"^panicked at ")),
    ("kernel-fault", re.compile(r"\b(?:#GP|#PF|page fault|double fault|triple fault)\b")),
)
# Plain `file does not exist` outside devmnt's per-exec noise (H13-findings: rc tries ./name first).
FDNE_RE = re.compile(r"file does not exist")
DEVMNT_NOISE_RE = re.compile(r"^devmnt: server error: file does not exist$")

WEDGE_RE = re.compile(r"wedgedbg: fully idle")
WEDGE_PROC_RE = re.compile(r"wedgedbg: pid=\d+ .*? name=(\S+)")
WEDGE_IGNORE = {"init", "pager", "boot", "paqfs", "rc", "cpurc", "devip-poll"}

WRAPPER_TIMEOUT_RE = re.compile(r"^x64-venue-check: wrapper timeout")
BUILD_FAIL_RE = re.compile(r"^error: (?:builder for|Cannot build|build of|.*failed to build|could not compile|.*assembly failed|.*iso-builder failed|1 dependencies of)")
ALL_PASS_RE = re.compile(r"ALL STAGES PASS")


def read_lines(path):
    with open(path, "rb") as f:
        data = f.read()
    text = data.replace(b"\x00", b"").decode("utf-8", errors="replace")
    return [ln.rstrip("\r") for ln in text.splitlines()]


def guess_gate(lines, path):
    for ln in lines:
        m = PREFIX_RE.search(ln)
        if m:
            return DRIVER_PREFIX[m.group(1)]
    base = os.path.basename(path)
    for g in GATES:
        if g in base:
            return g
    return None


def signature(lines, gate=None, path=""):
    gate = gate or guess_gate(lines, path)
    last_ok = None
    kind = None
    stage = None
    detail = None
    post = []
    passed = False
    for ln in lines:
        m = PREFIX_RE.search(ln)
        if not m:
            if WRAPPER_TIMEOUT_RE.match(ln) and kind is None:
                kind, detail = "wrapper-timeout", ln
            continue
        msg = m.group(2)
        ok = STAGE_OK_RE.search(msg)
        if ok:
            last_ok = ok.group(1)
            continue
        if ALL_PASS_RE.search(msg):
            passed = True
            continue
        if "post-pass ok" in msg:
            continue
        for k, rx, grp in FAIL_RULES:
            fm = rx.search(msg)
            if not fm:
                continue
            if k == "post-pass":
                post.append(fm.group(1).strip())
            if kind is None or kind == "wrapper-timeout":
                kind = k
                stage = fm.group(grp).strip() if grp else None
                detail = msg.strip()
            break

    markers = set()
    guest_lines = []
    for ln in lines:
        m = PREFIX_RE.search(ln)
        guest_lines.append(ln[:m.start(1)] if m else ln)
    for name, rx in GUEST_FAIL_RES:
        for ln in guest_lines:
            for gm in rx.finditer(ln):
                markers.add(f"{name}:{gm.group(1)}")
    causes = set()
    for name, rx in CAUSES:
        if any(rx.search(ln) for ln in lines):
            causes.add(name)
    if any(FDNE_RE.search(ln) and not DEVMNT_NOISE_RE.match(ln) for ln in lines):
        causes.add("file-does-not-exist")
    wedged = set()
    if any(WEDGE_RE.search(ln) for ln in lines):
        for ln in lines:
            wm = WEDGE_PROC_RE.search(ln)
            if wm and wm.group(1) not in WEDGE_IGNORE:
                wedged.add(wm.group(1))
        causes.add("wedge")
    missing_ok = sorted({p[len("missing T1-OK "):] for p in post if p.startswith("missing T1-OK ")})

    if passed and kind is None:
        verdict = "PASS"
    elif kind is None and any(BUILD_FAIL_RE.match(ln) for ln in lines) and last_ok is None:
        verdict, kind = "FAIL", "build"
    elif kind is None:
        verdict, kind = "FAIL", "incomplete"
    else:
        verdict = "FAIL"

    if stage is None:
        guest = sorted(m for m in markers if m.startswith(("netip:", "cpurc:")))
        if guest:
            stage = guest[0].split(":", 1)[1]
    if kind == "post-pass" and missing_ok:
        stage = "missing-T1-OK"

    sig = {
        "gate": gate,
        "verdict": verdict,
        "kind": None if verdict == "PASS" else kind,
        "stage": stage,
        "last_ok": last_ok,
        "markers": sorted(markers),
        "missing_t1_ok": missing_ok,
        "causes": sorted(causes),
        "wedged": sorted(wedged),
        "detail": detail,
    }
    sig["key"] = sig_key(sig)
    return sig


def sig_key(sig):
    if sig["verdict"] == "PASS":
        return "PASS"
    parts = [f"{sig['kind']}:{sig['stage'] or '-'}"]
    if sig["markers"]:
        parts.append(",".join(sig["markers"]))
    if sig["missing_t1_ok"]:
        parts.append("missing=" + ",".join(sig["missing_t1_ok"]))
    if sig["wedged"]:
        parts.append("wedge=" + ",".join(sig["wedged"]))
    return " | ".join(parts)


def short(sig):
    if sig is None:
        return "—"
    if sig["verdict"] == "PASS":
        return "PASS"
    s = f"{sig['kind']}@{sig['stage'] or '?'}"
    extra = [m for m in sig["markers"]][:3]
    if sig["wedged"]:
        extra.append("wedge:" + "/".join(sig["wedged"]))
    for c in sig["causes"]:
        if c in ("dhcp-recv-timeout", "unknown-tool", "file-does-not-exist", "fpprobe-bad", "cant-exec", "not-an-elf"):
            extra.append(c)
    return s + (" [" + "; ".join(extra) + "]" if extra else "")


def sig_file(path, gate=None):
    return signature(read_lines(path), gate=gate, path=path)


# Expected signature shifts between the Rosetta baselines and later refs.  `flag` names a
# meta.json `fixes` entry; when it is true at the run ref and false at the baseline, a changed
# signature matching `expect` is an expected shift, not a venue effect.
EXPECTED_SHIFTS = (
    {
        "id": "H13",
        "gate": "net-smoke",
        "flag": "H13",
        "from": "dhcp-recv-timeout",
        "expect": lambda s: s["verdict"] == "PASS" or "dhcp-recv-timeout" not in s["causes"],
        "note": "H13 ipconfig fix (e4ea190a): DHCP should pass dhcp-ok/dhcp-done; a remaining `dhcp recv: timeout` means the fix did not take (next suspect: src-0.0.0.0 broadcast egress)",
    },
    {
        "id": "H12-smoke",
        "gate": "smoke-smp1",
        "flag": "H12",
        "from": "wedge",
        "expect": lambda s: s["verdict"] == "PASS" or ("wedge" not in s["causes"] and (s["kind"] != "timeout" or "unknown-tool" in s["causes"])),
        "note": "H12 mntgen detach (eae30632): the hmntgen wedge goes; the cpu leg is expected to FAIL at KEYFS next (hkeyfs -> auxtools.elf has no keyfs: `unknown tool`, H1-A)",
    },
    {
        "id": "H12-auth",
        "gate": "auth",
        "flag": "H12",
        "from": "wedge",
        "expect": lambda s: s["verdict"] == "PASS" or ("wedge" not in s["causes"] and (s["kind"] != "timeout" or "unknown-tool" in s["causes"])),
        "note": "H12 mntgen detach (eae30632): the keysread wedge becomes an explicit keyfs failure (`unknown tool`) until keyfs exists",
    },
    {
        "id": "H20.4-auth",
        "gate": "auth",
        "flag": "H20.4",
        "from": None,
        "expect": lambda s: "file-does-not-exist" in s["causes"] or "cant-exec" in s["causes"],
        "note": "H20.4 unstages auth names that map to auxtools.elf without handlers: keyfs/authsrv legs fail with `file does not exist` / can't exec instead of `unknown tool`",
    },
    {
        "id": "MESH-ONLY-auth",
        "gate": "auth",
        "flag": "MESH-ONLY",
        "from": None,
        "expect": lambda s: s["verdict"] == "PASS" or not any(m.startswith("auth:") for m in s["markers"]),
        "note": "mesh-only rescope: boot-r9-auth-x64 is the two-guest domctl/noise_ik gate (stages A-*/B-* relayed as smoke-r9-auth-x64 lines); no AUTH-FAIL/keyfs vocabulary is emittable, so an AUTH-FAIL marker means a stale tree",
    },
    {
        "id": "MESH-ONLY-smoke",
        "gate": "smoke-smp1",
        "flag": "MESH-ONLY",
        "from": None,
        "expect": lambda s: s["verdict"] == "PASS" or not any(m in s["markers"] for m in ("cpurc:keyfs", "cpurc:authsrv-listen", "cpurc:pairing", "cpurc:listen-17010")),
        "note": "mesh-only rescope: the cpu leg is ETHER-OK, FACTOTUM-OK, CPUSRV-LISTEN, DONE; the pairing/keyfs/authsrv/listen-17010 FAIL markers no longer exist, so the H12/H20.4 keyfs expectations do not apply",
    },
    {
        "id": "H20.4-smoke",
        "gate": "smoke-smp1",
        "flag": "H20.4",
        "from": None,
        "expect": lambda s: "file-does-not-exist" in s["causes"] or "cant-exec" in s["causes"],
        "note": "H20.4: the cpu leg's KEYFS step fails with `file does not exist` once hkeyfs is no longer staged",
    },
)


def expected_shift(gate, run_fixes, base_fixes, base_sig, run_sig):
    hits = []
    for sh in EXPECTED_SHIFTS:
        if sh["gate"] != gate:
            continue
        if not run_fixes.get(sh["flag"]) or base_fixes.get(sh["flag"]):
            continue
        if sh["from"] and base_sig is not None and sh["from"] not in base_sig["causes"]:
            continue
        hits.append((sh, bool(sh["expect"](run_sig))))
    return hits


def classify(results, base, same_ref):
    """results: accel -> sig (native venue). base: Rosetta/Docker TCG sig or None."""
    kvm, kq, tcg = results.get("kvm"), results.get("kvm-qemu64"), results.get("tcg")
    is_pass = lambda s: s is not None and s["verdict"] == "PASS"
    is_fail = lambda s: s is not None and s["verdict"] != "PASS"
    base_fail = base is not None and base["verdict"] != "PASS"
    native = [s for s in (kvm, kq, tcg) if s is not None]
    if not native:
        return "NO-RUN", "no native run for this gate"
    if any(s["kind"] in ("build", "incomplete", "wrapper-timeout") for s in native if s["verdict"] != "PASS"):
        bad = [a for a, s in results.items() if s and s["kind"] in ("build", "incomplete", "wrapper-timeout")]
        return "INCONCLUSIVE", f"{'/'.join(bad)}: the gate did not reach a driver verdict (build failure, killed or wrapper timeout)"
    if all(is_pass(s) for s in native):
        if base_fail and same_ref and tcg is None:
            return "VENUE (Rosetta and/or TCG)", "passes under KVM; no native TCG run to split Rosetta from TCG"
        if base_fail and same_ref:
            return "VENUE (Rosetta/Docker)", "passes on every native accel; the Rosetta TCG run failed at the same ref"
        if base_fail:
            return "PASS (fixed since baseline?)", "passes natively; the Rosetta baseline is a different ref, so code change and venue are confounded"
        return "PASS", "passes on every native accel"
    if is_pass(kvm) and is_fail(tcg):
        if is_fail(kq) and kq["key"] == tcg["key"]:
            return "CODE (qemu64 CPU path)", "fails under KVM with -cpu qemu64 exactly as under TCG: a code path tied to the CPU model (e.g. fxsave), not TCG"
        if is_pass(kq):
            return "VENUE (TCG)", "passes under KVM with both host and qemu64 CPU models; fails only under TCG (timing/emulation)"
        return "TCG-ONLY (venue or qemu64 path)", "passes under KVM (cpu=host) but fails under TCG (cpu=qemu64); run accel kvm-qemu64 to split TCG from the CPU-model path"
    if is_fail(kvm) and is_fail(tcg):
        if kvm["key"] == tcg["key"]:
            return "CODE", "same signature under KVM and TCG on a native host"
        return "CODE (venue-dependent signature)", "fails under KVM and TCG with different signatures; both are native, so not Rosetta"
    if is_fail(kvm) and is_pass(tcg):
        return "CODE (KVM-only)", "fails under KVM only: timing/race or a host-CPU feature path"
    if tcg is not None and kvm is None:
        if is_fail(tcg):
            if base is not None and base["key"] == tcg["key"]:
                return "NOT ROSETTA (TCG or code)", "native TCG reproduces the Rosetta signature exactly; a KVM run is needed to split TCG from code"
            return "NOT ROSETTA (TCG or code; signature moved)", "native TCG fails with a different signature than the Rosetta baseline; a KVM run is needed"
    if kvm is not None and tcg is None:
        if is_fail(kvm):
            return "CODE", "fails under KVM on a native host"
    return "UNCLASSIFIED", "combination not covered by the rules; read the logs"


def load_json(path):
    with open(path, "r", encoding="utf-8") as f:
        return json.load(f)


def pick_baseline(baseline, meta):
    if not baseline:
        return None, False
    entries = baseline.get("baselines", [])
    for e in entries:
        if meta.get("tree") and e.get("tree") == meta.get("tree"):
            return e, True
    for e in entries:
        if e.get("label") == meta.get("label"):
            return e, True
    for e in entries:
        if e.get("default"):
            return e, False
    return None, False


def report(run_root, baseline_path, json_out):
    baseline = load_json(baseline_path) if baseline_path and os.path.exists(baseline_path) else None
    rows = []
    labels = sorted(d for d in os.listdir(run_root) if os.path.isfile(os.path.join(run_root, d, "meta.json")))
    for label in labels:
        meta = load_json(os.path.join(run_root, label, "meta.json"))
        base_entry, same_ref = pick_baseline(baseline, meta)
        for gate in GATES:
            results = {}
            for accel in ACCELS:
                log = os.path.join(run_root, label, accel, f"{gate}.log")
                if os.path.exists(log):
                    results[accel] = sig_file(log, gate)
            if not results:
                continue
            base_sig = base_entry["gates"].get(gate) if base_entry else None
            cls, why = classify(results, base_sig, same_ref)
            shifts = []
            if base_sig is not None:
                for accel, s in results.items():
                    unchanged = s["key"] == base_sig["key"]
                    for sh, ok in expected_shift(gate, meta.get("fixes", {}), base_entry.get("fixes", {}), base_sig, s):
                        if ok:
                            verdict = "EXPECTED shift"
                        elif unchanged:
                            verdict = "UNEXPECTED: fix present but signature unchanged"
                        else:
                            verdict = "UNEXPECTED shift"
                        shifts.append(f"{accel}: {verdict} {sh['id']} — {sh['note']}")
            vs_base = "—"
            if base_sig is not None:
                same = [a for a, s in results.items() if s["key"] == base_sig["key"]]
                vs_base = ("same as Rosetta: " + ",".join(same)) if same else "differs from Rosetta"
            rows.append({
                "ref": label,
                "sha": meta.get("sha", ""),
                "gate": gate,
                "results": {a: s for a, s in results.items()},
                "baseline": base_entry["label"] if base_entry else None,
                "baseline_same_ref": same_ref,
                "baseline_sig": base_sig,
                "vs_baseline": vs_base,
                "class": cls,
                "why": why,
                "shifts": shifts,
            })

    out = ["# x64 venue check (H16)", ""]
    out.append("| ref | gate | kvm | kvm-qemu64 | tcg | Rosetta baseline | vs baseline | class |")
    out.append("|---|---|---|---|---|---|---|---|")
    for r in rows:
        b = r["baseline_sig"]
        bl = f"{r['baseline']}{'' if r['baseline_same_ref'] else ' (other ref)'}: {short(b)}" if b else "—"
        out.append("| {} | {} | {} | {} | {} | {} | {} | **{}** |".format(
            r["ref"], r["gate"], short(r["results"].get("kvm")), short(r["results"].get("kvm-qemu64")),
            short(r["results"].get("tcg")), bl, r["vs_baseline"], r["class"]))
    out.append("")
    for r in rows:
        out.append(f"- {r['ref']} {r['gate']}: {r['class']} — {r['why']}")
        for s in r["shifts"]:
            out.append(f"  - {s}")
    out.append("")
    text = "\n".join(out)
    if json_out:
        with open(json_out, "w", encoding="utf-8") as f:
            json.dump(rows, f, indent=2, sort_keys=True)
    return text, rows


def cmd_sig(args):
    for p in args.logs:
        print(json.dumps(dict(sig_file(p, args.gate), path=p), sort_keys=True))
    return 0


def cmd_baseline(args):
    entries = []
    for spec in args.specs:
        parts = spec.split("=")
        if len(parts) not in (5, 6):
            print(f"bad spec {spec!r}: want label=ref=tree=venue=dir[=prefix]", file=sys.stderr)
            return 2
        label, ref, tree, venue, d = parts[:5]
        prefix = parts[5] if len(parts) == 6 else "gate-"
        gates = {}
        for g in GATES:
            p = os.path.join(d, f"{prefix}{g}.log")
            if os.path.exists(p):
                s = sig_file(p, g)
                s.pop("detail", None)
                gates[g] = s
        fixes = dict(kv.split(":", 1) for kv in args.fixes.get(label, []))
        entries.append({
            "label": label, "ref": ref, "tree": tree, "venue": venue,
            "default": label == args.default,
            "fixes": {k: v == "1" for k, v in fixes.items()},
            "gates": gates,
        })
    doc = {"comment": "Rosetta/Docker Desktop amd64 TCG signatures (H11/H16), generated by x64-venue-sig.py baseline", "baselines": entries}
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(doc, f, indent=2, sort_keys=True)
        f.write("\n")
    return 0


def cmd_report(args):
    text, _ = report(args.run_root, args.baseline, args.json)
    print(text)
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__)
    sub = ap.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("sig")
    s.add_argument("--gate", choices=GATES)
    s.add_argument("logs", nargs="+")
    s.set_defaults(fn=cmd_sig)
    b = sub.add_parser("baseline")
    b.add_argument("--out", required=True)
    b.add_argument("--default", help="label used for refs without an exact baseline")
    b.add_argument("--fix", action="append", default=[], help="label:FLAG:0|1")
    b.add_argument("specs", nargs="+")
    b.set_defaults(fn=cmd_baseline)
    r = sub.add_parser("report")
    r.add_argument("--run-root", required=True)
    r.add_argument("--baseline")
    r.add_argument("--json")
    r.set_defaults(fn=cmd_report)
    args = ap.parse_args(argv)
    if args.cmd == "baseline":
        args.fixes = {}
        for f in args.fix:
            label, kv = f.split(":", 1)
            args.fixes.setdefault(label, []).append(kv)
    return args.fn(args)


if __name__ == "__main__":
    sys.exit(main())
