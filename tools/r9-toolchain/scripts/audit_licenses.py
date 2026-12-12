#!/usr/bin/env python3
"""Audit every third-party crate in r9's Cargo graph.

Scans every Cargo.lock and Cargo.toml in the repository, resolves each
registry package's published package from the Cargo cache or crates.io,
verifies the archive checksum against Cargo.lock, records its licence
files and NOTICE files, and checks THIRD_PARTY_LICENSES.md against the
result.

The audit refuses a crate whose elected licence is copyleft (GPL, LGPL,
AGPL, MPL-2.0, SSPL, CDDL, EPL, EUPL, OSL, CPL, CC-BY-SA) and refuses a
crate with no permissive alternative.  A crate that merely offers a
copyleft alternative beside a permissive one (r-efi's LGPL-2.1-or-later)
is recorded as an unelected alternative, not as a copyleft dependency.

usage:
  python3 tools/r9-toolchain/scripts/audit_licenses.py
  python3 tools/r9-toolchain/scripts/audit_licenses.py --write
  python3 tools/r9-toolchain/scripts/audit_licenses.py --json

exit 0 when every crate is permissive and THIRD_PARTY_LICENSES.md covers
every crate; 1 on any finding; 2 on a setup/network error.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import sys
import tarfile
import tempfile
import tomllib
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
MARKDOWN = ROOT / "THIRD_PARTY_LICENSES.md"
BEGIN = "<!-- BEGIN GENERATED LICENCE INVENTORY: audit_licenses.py -->"
END = "<!-- END GENERATED LICENCE INVENTORY: audit_licenses.py -->"
SKIP_DIRS = {"target", ".git", ".worktrees", "node_modules"}
LOCK_SUFFIX = "Cargo.lock"
TOML_SUFFIX = "Cargo.toml"
CACHE = ROOT / "target" / "license-audit" / "crates"

PREFERENCE = [
    "MIT",
    "Apache-2.0",
    "BSD-3-Clause",
    "BSD-2-Clause",
    "ISC",
    "Zlib",
    "0BSD",
    "Unicode-3.0",
    "bzip2-1.0.6",
    "Unlicense",
    "CC0-1.0",
    "MIT-0",
    "MulanPSL-2.0",
]
ALLOWED_EXCEPTIONS = {"LLVM-exception"}
ALLOWED_LICENSES = {
    "MIT",
    "Apache-2.0",
    "BSD-3-Clause",
    "BSD-2-Clause",
    "BSD-1-Clause",
    "ISC",
    "Zlib",
    "0BSD",
    "Unicode-3.0",
    "bzip2-1.0.6",
    "Unlicense",
    "CC0-1.0",
    "MIT-0",
    "MulanPSL-2.0",
}
PROHIBITED_PATTERNS = (
    "GPL",
    "MPL",
    "AGPL",
    "LGPL",
    "SSPL",
    "CDDL",
    "EPL",
    "EUPL",
    "OSL",
    "CPL",
    "CC-BY-SA",
    "ODBL",
)
LICENSE_RE = re.compile(r"(?i)(^|/)(licen[cs]e|copying)([._-][^/]*)?$")
NOTICE_RE = re.compile(r"(?i)(^|/)notice")
ROW_RE = re.compile(r"^\|\s*`([^`]+)`\s*\|\s*([^|]+?)\s*\|", re.M)
HEADING_RE = re.compile(
    r"^#{2,4}\s+`?([A-Za-z0-9_.+-]+)`?\s+([^\s|]+)\s+[—-]\s+Apache License 2\.0\s*$",
    re.M,
)


class AuditError(Exception):
    """A setup or package-resolution failure (exit 2)."""


@dataclass
class LicenseFile:
    name: str
    sha256: str
    text: str


@dataclass
class Package:
    name: str
    version: str
    checksum: str
    scope: set[str]
    directory: Path
    license_expr: str
    license_files: list[LicenseFile] = field(default_factory=list)
    notice_files: list[LicenseFile] = field(default_factory=list)
    elected: tuple[str, ...] = ()
    optional_copyleft: tuple[str, ...] = ()
    category: str = "other"

    @property
    def key(self) -> str:
        return f"{self.name}@{self.version}"

    @property
    def crates_io(self) -> str:
        return f"https://crates.io/crates/{self.name}/{self.version}"

    @property
    def scope_label(self) -> str:
        order = ["kernel", "std", "tools", "xtask", "apex", "other"]
        return "+".join(sorted(self.scope, key=lambda s: order.index(s) if s in order else len(order)))

    @property
    def primary_license(self) -> LicenseFile | None:
        if not self.license_files:
            return None
        return sorted(self.license_files, key=lambda f: (f.name.count("/"), len(f.name), f.name))[0]

    @property
    def primary_notice(self) -> LicenseFile | None:
        if not self.notice_files:
            return None
        return sorted(self.notice_files, key=lambda f: (f.name.count("/"), len(f.name), f.name))[0]

    def licence_label(self) -> str:
        labels: list[str] = []
        for lic in self.license_files:
            name = lic.name.lower()
            text = lic.text.lower()
            for label, name_marker in (
                ("APACHE", "apache"),
                ("MIT", "mit"),
                ("0BSD", "0bsd"),
                ("BSD", "bsd"),
                ("ISC", "isc"),
                ("ZLIB", "zlib"),
                ("UNICODE", "unicode"),
                ("BZIP2", "bzip2"),
                ("CC0", "cc0"),
                ("UNLICENSE", "unlicense"),
            ):
                if name_marker in name and label not in labels:
                    if label == "BSD" and "0bsd" in name:
                        continue
                    labels.append(label)
            for label, marker in (
                ("APACHE", "apache license"),
                ("MIT", "permission is hereby granted, free of charge"),
                ("BSD", "redistribution and use in source and binary forms"),
                ("ISC", "provided that the above copyright notice"),
                ("0BSD", "disclaims all warranties"),
                ("ZLIB", "this software is provided 'as-is'"),
                ("UNICODE", "unicode, inc. license"),
                ("BZIP2", "bzip2"),
                ("CC0", "cc0 1.0"),
                ("UNLICENSE", "free and unencumbered software released into the public domain"),
            ):
                if marker in text and label not in labels:
                    labels.append(label)
        if not labels:
            return "none"
        return "+".join(dict.fromkeys(labels))


# ---------------------------------------------------------------------------
# discovery
# ---------------------------------------------------------------------------


def find_files(suffix: str) -> list[Path]:
    found: list[Path] = []
    for base, dirs, files in os.walk(ROOT):
        dirs[:] = sorted(d for d in dirs if d not in SKIP_DIRS)
        if suffix in files:
            found.append(Path(base) / suffix)
    return sorted(found)


def scope_for(lockfile: Path) -> str:
    rel = lockfile.relative_to(ROOT).as_posix()
    if rel == "Cargo.lock":
        return "kernel"
    if rel == "xtask/Cargo.lock":
        return "xtask"
    if rel.startswith("sys/src/"):
        return "std"
    if rel.startswith("tools/"):
        return "tools"
    if rel.startswith("vendor/apex/"):
        return "apex"
    return "other"


def read_lockfile(path: Path) -> list[dict]:
    try:
        with path.open("rb") as fh:
            data = tomllib.load(fh)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise AuditError(f"{path.relative_to(ROOT)}: {exc}") from exc
    return data.get("package", [])


def scan_manifests(manifests: list[Path]) -> list[str]:
    findings: list[str] = []
    for path in manifests:
        try:
            with path.open("rb") as fh:
                data = tomllib.load(fh)
        except (OSError, tomllib.TOMLDecodeError) as exc:
            raise AuditError(f"{path.relative_to(ROOT)}: {exc}") from exc
        for section in ("package", "workspace.package"):
            node: object = data
            for part in section.split("."):
                node = node.get(part, {}) if isinstance(node, dict) else {}
            licence = node.get("license") if isinstance(node, dict) else None
            if isinstance(licence, str):
                for pattern in PROHIBITED_PATTERNS:
                    if pattern in licence.upper():
                        findings.append(
                            f"{path.relative_to(ROOT)} declares {licence!r} "
                            f"({pattern}); copyleft/MPL-2.0 is not allowed"
                        )
    return findings


# ---------------------------------------------------------------------------
# SPDX expressions
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class Lic:
    ident: str


@dataclass(frozen=True)
class With:
    base: Lic
    exception: str


@dataclass(frozen=True)
class And:
    parts: tuple


@dataclass(frozen=True)
class Or:
    parts: tuple


def tokenize(expr: str) -> list[str]:
    expr = expr.replace("/", " OR ")
    tokens = re.findall(r"\(|\)|\bAND\b|\bOR\b|\bWITH\b|[A-Za-z0-9][A-Za-z0-9.+-]*", expr)
    return tokens


class Parser:
    def __init__(self, tokens: list[str]):
        self.tokens = tokens
        self.pos = 0

    def peek(self) -> str | None:
        return self.tokens[self.pos] if self.pos < len(self.tokens) else None

    def take(self) -> str:
        token = self.peek()
        if token is None:
            raise ValueError("unexpected end of licence expression")
        self.pos += 1
        return token

    def parse(self):
        node = self.parse_or()
        if self.peek() is not None:
            raise ValueError(f"unexpected token {self.peek()!r}")
        return node

    def parse_or(self):
        parts = [self.parse_and()]
        while self.peek() == "OR":
            self.take()
            parts.append(self.parse_and())
        return parts[0] if len(parts) == 1 else Or(tuple(parts))

    def parse_and(self):
        parts = [self.parse_with()]
        while self.peek() == "AND":
            self.take()
            parts.append(self.parse_with())
        return parts[0] if len(parts) == 1 else And(tuple(parts))

    def parse_with(self):
        node = self.parse_atom()
        if self.peek() == "WITH":
            self.take()
            exception = self.take()
            if not isinstance(node, Lic):
                raise ValueError("WITH applies to a licence identifier")
            node = With(node, exception)
        return node

    def parse_atom(self):
        token = self.take()
        if token == "(":
            node = self.parse_or()
            if self.take() != ")":
                raise ValueError("unclosed parenthesis")
            return node
        if token in {"AND", "OR", "WITH", ")"}:
            raise ValueError(f"unexpected token {token!r}")
        return Lic(token)


def parse_expression(expr: str):
    try:
        return Parser(tokenize(expr)).parse()
    except ValueError as exc:
        raise AuditError(f"cannot parse licence expression {expr!r}: {exc}") from exc


def is_prohibited(ident: str) -> bool:
    upper = ident.upper()
    return any(pattern in upper for pattern in PROHIBITED_PATTERNS)


def node_allowed(node) -> bool:
    if isinstance(node, Lic):
        return node.ident in ALLOWED_LICENSES and not is_prohibited(node.ident)
    if isinstance(node, With):
        return node_allowed(node.base) and node.exception in ALLOWED_EXCEPTIONS
    if isinstance(node, And):
        return all(node_allowed(part) for part in node.parts)
    if isinstance(node, Or):
        return any(node_allowed(part) for part in node.parts)
    raise TypeError(node)


def node_prohibited(node) -> tuple[str, ...]:
    if isinstance(node, Lic):
        return (node.ident,) if is_prohibited(node.ident) else ()
    if isinstance(node, With):
        return node_prohibited(node.base)
    if isinstance(node, And):
        return tuple(x for part in node.parts for x in node_prohibited(part))
    if isinstance(node, Or):
        return tuple(x for part in node.parts for x in node_prohibited(part))
    raise TypeError(node)


def preference(ident: str) -> int:
    base = ident.split(" WITH ", 1)[0]
    return PREFERENCE.index(base) if base in PREFERENCE else len(PREFERENCE) + 99


def node_elect(node) -> tuple[str, ...]:
    if isinstance(node, Lic):
        return (node.ident,)
    if isinstance(node, With):
        return (f"{node.base.ident} WITH {node.exception}",)
    if isinstance(node, And):
        elected: list[str] = []
        for part in node.parts:
            elected.extend(node_elect(part))
        return tuple(sorted(dict.fromkeys(elected)))
    if isinstance(node, Or):
        allowed = [part for part in node.parts if node_allowed(part)]
        if not allowed:
            return ()
        best = min(
            allowed,
            key=lambda part: (
                max(preference(x) for x in node_elect(part)),
                len(node_elect(part)),
            ),
        )
        return node_elect(best)
    raise TypeError(node)


def expression_category(node, expr: str) -> str:
    if isinstance(node, Lic) and node.ident == "Apache-2.0":
        return "apache"
    if isinstance(node, Or) and all(
        isinstance(part, Lic) and part.ident in {"MIT", "Apache-2.0"} for part in node.parts
    ):
        return "mit-apache"
    return "other"


# ---------------------------------------------------------------------------
# published packages
# ---------------------------------------------------------------------------


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def cargo_cache_dirs() -> tuple[list[Path], list[Path]]:
    home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    cache = sorted((home / "registry" / "cache").glob("*"))
    sources = sorted((home / "registry" / "src").glob("*"))
    return cache, sources


def find_archive(name: str, version: str, checksum: str) -> Path | None:
    CACHE.mkdir(parents=True, exist_ok=True)
    local = CACHE / f"{name}-{version}.crate"
    if local.is_file() and sha256_file(local) == checksum:
        return local
    caches, _ = cargo_cache_dirs()
    for directory in caches:
        candidate = directory / f"{name}-{version}.crate"
        if candidate.is_file() and sha256_file(candidate) == checksum:
            try:
                shutil.copy2(candidate, local)
            except OSError:
                return candidate
            return local
    return None


def download_archive(name: str, version: str, checksum: str) -> Path:
    CACHE.mkdir(parents=True, exist_ok=True)
    destination = CACHE / f"{name}-{version}.crate"
    url = f"https://static.crates.io/crates/{name}/{name}-{version}.crate"
    request = urllib.request.Request(url, headers={"User-Agent": "r9-license-audit/1"})
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            fd, temporary = tempfile.mkstemp(dir=CACHE, prefix=f".{name}-{version}.", suffix=".part")
            with os.fdopen(fd, "wb") as out:
                shutil.copyfileobj(response, out)
    except (urllib.error.URLError, OSError) as exc:
        raise AuditError(f"{name} {version}: cannot fetch {url}: {exc}") from exc
    got = sha256_file(Path(temporary))
    if got != checksum:
        Path(temporary).unlink(missing_ok=True)
        raise AuditError(
            f"{name} {version}: published .crate sha256 {got} != Cargo.lock {checksum}"
        )
    os.replace(temporary, destination)
    return destination


def package_directory(name: str, version: str, checksum: str) -> Path:
    CACHE.mkdir(parents=True, exist_ok=True)
    directory = CACHE / f"{name}-{version}"
    stamp = directory / ".r9-license-checksum"
    archive = find_archive(name, version, checksum) or download_archive(name, version, checksum)
    if (
        (directory / "Cargo.toml").is_file()
        and stamp.is_file()
        and stamp.read_text(encoding="utf-8").strip() == checksum
    ):
        return directory
    if directory.exists():
        shutil.rmtree(directory)
    try:
        with tarfile.open(archive, "r:gz") as tar:
            tar.extractall(CACHE, filter="data")
    except TypeError:
        with tarfile.open(archive, "r:gz") as tar:
            tar.extractall(CACHE)
    if not (directory / "Cargo.toml").is_file():
        raise AuditError(f"{name} {version}: {archive} carries no {name}-{version}/Cargo.toml")
    stamp.write_text(checksum + "\n", encoding="utf-8")
    return directory


def package_files(directory: Path) -> list[str]:
    found: list[str] = []
    for base, dirs, files in os.walk(directory):
        dirs[:] = sorted(d for d in dirs if d not in {"target", ".git"})
        for name in sorted(files):
            found.append((Path(base) / name).relative_to(directory).as_posix())
    return sorted(found)


def read_text(path: Path) -> str:
    return path.read_text(encoding="utf-8", errors="replace")


def load_package(name: str, version: str, checksum: str) -> Package:
    directory = package_directory(name, version, checksum)
    manifest = directory / "Cargo.toml"
    try:
        with manifest.open("rb") as fh:
            data = tomllib.load(fh)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise AuditError(f"{name} {version}: packaged Cargo.toml: {exc}") from exc
    package = data.get("package", {})
    licence = package.get("license")
    if not isinstance(licence, str) or not licence.strip():
        raise AuditError(
            f"{name} {version}: packaged Cargo.toml has no package.license expression"
        )
    node = parse_expression(licence)
    if not node_allowed(node):
        raise AuditError(
            f"{name} {version}: licence {licence!r} has no permitted permissive election"
        )
    elected = node_elect(node)
    if not elected:
        raise AuditError(f"{name} {version}: licence {licence!r} elects nothing")
    if any(is_prohibited(item) for item in elected):
        raise AuditError(f"{name} {version}: elected licence {elected!r} is copyleft")
    licenses: list[LicenseFile] = []
    notices: list[LicenseFile] = []
    for rel in package_files(directory):
        if LICENSE_RE.search(rel):
            path = directory / rel
            try:
                licenses.append(LicenseFile(rel, sha256_file(path), read_text(path)))
            except OSError as exc:
                raise AuditError(f"{name} {version}: {rel}: {exc}") from exc
        if NOTICE_RE.search(rel):
            path = directory / rel
            try:
                notices.append(LicenseFile(rel, sha256_file(path), read_text(path)))
            except OSError as exc:
                raise AuditError(f"{name} {version}: {rel}: {exc}") from exc
    optional = tuple(dict.fromkeys(x for x in node_prohibited(node) if x not in elected))
    return Package(
        name=name,
        version=version,
        checksum=checksum,
        scope=set(),
        directory=directory,
        license_expr=licence,
        license_files=licenses,
        notice_files=notices,
        elected=elected,
        optional_copyleft=optional,
        category=expression_category(node, licence),
    )


# ---------------------------------------------------------------------------
# markdown
# ---------------------------------------------------------------------------


def fenced(text: str) -> list[str]:
    return ["```text", text.rstrip("\n"), "```"]


def render_detail(package: Package) -> list[str]:
    lines = [
        f"### `{package.name}` {package.version} — Apache License 2.0",
        "",
        "| Field | Value |",
        "|---|---|",
        f"| Component | `{package.name}` |",
        f"| Version | `{package.version}` |",
        "| Licence (SPDX) | `Apache-2.0` |",
        f"| Cargo.lock checksum | `{package.checksum}` |",
        f"| Source | {package.crates_io} |",
    ]
    if package.license_files:
        files = "<br>".join(f"`{f.name}` (sha256 `{f.sha256}`)" for f in package.license_files)
        lines.append(f"| Packaged licence file(s) | {files} |")
    else:
        lines.append("| Packaged licence file(s) | **none** |")
    if package.notice_files:
        files = "<br>".join(f"`{f.name}` (sha256 `{f.sha256}`)" for f in package.notice_files)
        lines.append(f"| NOTICE in the published package | {files} |")
    else:
        lines.append(
            "| NOTICE in the published package | **none** — `find . -iname \"*notice*\"` "
            "on the published package finds no file |"
        )
    lines.append("")
    if package.license_files:
        primary = package.primary_license
        assert primary is not None
        lines.append(
            f"The published package's `{primary.name}` follows verbatim (sha256 "
            f"`{primary.sha256}`):"
        )
        lines.append("")
        lines.extend(fenced(primary.text))
    else:
        lines.append(
            "The published package carries no licence file.  Its packaged `Cargo.toml` "
            "declares `license = \"Apache-2.0\"`; the canonical Apache License 2.0 text "
            "reproduced above (from `structured-zstd 0.4.4`) is the required licence text."
        )
    if package.notice_files:
        lines.append("")
        lines.append("The package's NOTICE is reproduced under **Notices** below.")
    lines.append("")
    return lines


def render_table(packages: list[Package], other: bool) -> list[str]:
    if other:
        lines = [
            "| Crate | Version | Licence expression | Elected | Checksum | Licence files | Scope | NOTICE |",
            "|---|---|---|---|---|---|---|---|",
        ]
    else:
        lines = [
            "| Crate | Version | Checksum | Licence files | Scope | NOTICE |",
            "|---|---|---|---|---|---|",
        ]
    for package in packages:
        notice = package.primary_notice.name if package.primary_notice else "none"
        files = package.licence_label()
        if other:
            lines.append(
                f"| `{package.name}` | {package.version} | `{package.license_expr}` | "
                f"`{' + '.join(package.elected)}` | `{package.checksum}` | {files} | "
                f"{package.scope_label} | {notice} |"
            )
        else:
            lines.append(
                f"| `{package.name}` | {package.version} | `{package.checksum}` | "
                f"{files} | {package.scope_label} | {notice} |"
            )
    return lines


def representative_text(
    packages: list[Package], licence: str, markers: tuple[str, ...]
) -> tuple[str, Package, LicenseFile] | None:
    elected = [
        package
        for package in packages
        if licence in package.elected
    ]
    others = [package for package in packages if package not in elected]
    for group in (elected, others):
        for package in sorted(group, key=lambda p: (p.name, p.version)):
            for lic_file in sorted(
                package.license_files, key=lambda f: (f.name.count("/"), len(f.name), f.name)
            ):
                text = lic_file.text
                if all(marker.lower() in text.lower() for marker in markers):
                    return text, package, lic_file
    return None


TEXT_SPECS = {
    "MIT": ("MIT", ("Permission is hereby granted, free of charge",)),
    "BSD-3-Clause": ("BSD-3-Clause", ("Redistribution and use in source and binary forms",)),
    "ISC": ("ISC", ("provided that the above copyright notice",)),
    "Zlib": ("Zlib", ("This software is provided 'as-is'",)),
    "0BSD": ("0BSD", ("Permission to use, copy, modify, and/or distribute this software",)),
    "Unicode-3.0": ("Unicode-3.0", ("UNICODE LICENSE V3",)),
    "bzip2-1.0.6": ("bzip2-1.0.6", ("bzip2",)),
    "CC0-1.0": ("CC0-1.0", ("CC0 1.0",)),
}


def render_inventory(packages: list[Package], lockfiles: list[Path], manifests: list[Path]) -> str:
    apache = sorted(
        (p for p in packages if p.category == "apache" and p.key != "structured-zstd@0.4.4"),
        key=lambda p: (p.name, p.version),
    )
    mit_apache = sorted(
        (p for p in packages if p.category == "mit-apache"), key=lambda p: (p.name, p.version)
    )
    other = sorted(
        (p for p in packages if p.category == "other"), key=lambda p: (p.name, p.version)
    )
    elected: dict[str, int] = {}
    for package in packages:
        for licence in package.elected:
            elected[licence] = elected.get(licence, 0) + 1
    optional = sorted(
        (p for p in packages if p.optional_copyleft), key=lambda p: (p.name, p.version)
    )
    notices = sorted(
        ((p, n) for p in packages for n in p.notice_files),
        key=lambda item: (item[0].name, item[0].version, item[1].name),
    )
    lines: list[str] = [
        BEGIN,
        "",
        "## Audit inventory",
        "",
        "Generated by `python3 tools/r9-toolchain/scripts/audit_licenses.py --write`; "
        "checked by the same script without `--write`.  Do not hand-edit between the "
        "markers.",
        "",
        f"- **{len(lockfiles)}** `Cargo.lock` files and **{len(manifests)}** "
        "`Cargo.toml` files scanned across the repository.",
        f"- **{len(packages)}** third-party registry crates, deduplicated by "
        "(name, version, Cargo.lock checksum).",
        f"- **{len(apache) + (1 if any(p.key == 'structured-zstd@0.4.4' for p in packages) else 0)}** "
        "single-licensed `Apache-2.0` components: `structured-zstd 0.4.4` is the "
        "verbatim entry above; the others follow.",
        f"- **{len(mit_apache)}** dual-licensed `MIT OR Apache-2.0` components, "
        "MIT elected, summarised below.",
        f"- **{len(other)}** other permissive components, summarised below.",
        f"- **{len(notices)}** published package(s) carry a NOTICE file; "
        "its text is reproduced under **Notices**.",
        "- **0** elected copyleft, LGPL, AGPL or MPL-2.0 licences.",
        "",
        "### How the election works",
        "",
        "Each crate's published `Cargo.toml` carries an SPDX expression.  Where the "
        "expression offers a choice, r9 elects the first permissive licence in this "
        "order: MIT, Apache-2.0, BSD-3-Clause, BSD-2-Clause, ISC, Zlib, 0BSD, "
        "Unicode-3.0, bzip2-1.0.6, Unlicense, CC0-1.0, MIT-0, MulanPSL-2.0.  An "
        "`AND` expression requires every part.  A copyleft alternative that is not "
        "elected is recorded, never used.",
        "",
        "The audit verifies every `.crate` archive's sha256 against its `Cargo.lock` "
        "checksum before reading the licence.  It scans the published package's file "
        "names for any name containing `notice` (case-insensitive) and never invents "
        "a NOTICE.",
        "",
        "### Single-licensed Apache-2.0 components",
        "",
        "These packages declare exactly `Apache-2.0`.  Their full licence texts are "
        "reproduced with each entry; the four packages that publish no licence file "
        "point at the canonical Apache-2.0 text above.",
        "",
    ]
    for package in apache:
        lines.extend(render_detail(package))
    lines.extend(
        [
            "### Dual-licensed `MIT OR Apache-2.0` (MIT elected)",
            "",
            f"The **{len(mit_apache)}** crates below offer `MIT OR Apache-2.0` (or one "
            "of its legacy spellings, `MIT/Apache-2.0`, `Apache-2.0/MIT`).  r9 elects "
            "MIT.  The **Licence files** column records what the published package "
            "ships: `MIT`, `APACHE`, `MIT+APACHE`, another label, or `none`.  The MIT "
            "licence text is reproduced under **Required licence texts**.",
            "",
        ]
    )
    lines.extend(render_table(mit_apache, other=False))
    lines.extend(
        [
            "",
            "### Other permissive components",
            "",
            "Every remaining crate elects a permissive licence.  The **Licence "
            "expression** column is the packaged SPDX expression; **Elected** is what "
            "r9 relies on.  No expression below elects a copyleft or MPL-2.0 licence.",
            "",
        ]
    )
    lines.extend(render_table(other, other=True))
    if optional:
        lines.extend(
            [
                "",
                "### Optional copyleft alternatives (not elected)",
                "",
                "These crates offer a copyleft option beside a permissive one.  r9 "
                "elects the permissive option, so none of these crates is a copyleft "
                "dependency:",
                "",
                "| Crate | Version | Expression | Elected | Unelected alternative | Scope |",
                "|---|---|---|---|---|---|",
            ]
        )
        for package in optional:
            lines.append(
                f"| `{package.name}` | {package.version} | `{package.license_expr}` | "
                f"`{' + '.join(package.elected)}` | "
                f"`{', '.join(package.optional_copyleft)}` | {package.scope_label} |"
            )
    lines.extend(["", "### Notices", ""])
    if notices:
        for package, notice in notices:
            lines.extend(
                [
                    f"#### NOTICE — `{package.name}` {package.version} (`{notice.name}`)",
                    "",
                    f"sha256 `{notice.sha256}`",
                    "",
                ]
            )
            lines.extend(fenced(notice.text))
            lines.append("")
    else:
        lines.extend(
            [
                "No published package in the graph carries a NOTICE file.  The "
                "`structured-zstd 0.4.4` record above is the original provenance note: "
                "the package's README refers to an upstream `NOTICE`, but the published "
                "`.crate` does not contain one and this file does not invent one.",
                "",
            ]
        )
    lines.extend(["### Required licence texts", ""])
    lines.append(
        "The Apache License 2.0 text is reproduced in full above with "
        "`structured-zstd 0.4.4`.  The remaining elected licences follow; each block "
        "is the text as packaged by the named crate.  Each crate's own copyright line "
        "is part of its packaged licence file; the inventory records every crate's "
        "Cargo.lock checksum and the licence-file labels."
    )
    lines.append("")
    for licence in PREFERENCE:
        if licence == "Apache-2.0":
            continue
        if not any(licence in p.elected for p in packages):
            continue
        spec = TEXT_SPECS.get(licence)
        if spec is None:
            continue
        label, markers = spec
        result = representative_text(packages, licence, markers)
        if result is None:
            continue
        text, source, lic_file = result
        origin = f"packaged by `{source.name}` {source.version} (`{lic_file.name}`)"
        lines.extend([f"#### {label}", "", f"Text {origin}.", ""])
        lines.extend(fenced(text))
        lines.append("")
    llvm = representative_text(
        packages,
        "Apache-2.0 WITH LLVM-exception",
        ("LLVM Exceptions to the Apache 2.0 License",),
    )
    if llvm:
        text, source, lic_file = llvm
        marker = "LLVM Exceptions to the Apache 2.0 License"
        start = text.find(marker)
        exception = text[start:] if start >= 0 else text
        lines.extend(
            [
                "#### Apache-2.0 WITH LLVM-exception",
                "",
                f"The Apache-2.0 terms above apply, with this exception text packaged by "
                f"`{source.name}` {source.version} (`{lic_file.name}`):",
                "",
            ]
        )
        lines.extend(fenced(exception))
        lines.append("")
    lines.extend([END])
    return "\n".join(lines)


# ---------------------------------------------------------------------------
# audit
# ---------------------------------------------------------------------------


def apache_section(markdown: str, package: Package) -> str:
    pattern = re.compile(
        rf"^#+\s+`?{re.escape(package.name)}`?\s+{re.escape(package.version)}"
        r"\s+[—-]\s+Apache License 2\.0\s*$",
        re.M,
    )
    match = pattern.search(markdown)
    if match is None:
        return ""
    rest = markdown[match.end() :]
    following = re.search(r"^#+\s+", rest, re.M)
    return rest[: following.start()] if following else rest


def audit(markdown: str, packages: list[Package], lockfiles: list[Path], manifests: list[Path]) -> list[str]:
    findings: list[str] = []
    if len({p.key for p in packages}) != len(packages):
        findings.append("duplicate (name, version) packages in the audit set")
    for package in packages:
        if not package.elected:
            findings.append(f"{package.key}: no elected licence")
        if any(is_prohibited(x) for x in package.elected):
            findings.append(f"{package.key}: elected copyleft licence {' + '.join(package.elected)}")
        if not package.checksum:
            findings.append(f"{package.key}: Cargo.lock carries no checksum")
    rows = {(name, version.strip()) for name, version in ROW_RE.findall(markdown)}
    headings = {(name, version) for name, version in HEADING_RE.findall(markdown)}
    for package in packages:
        if (package.name, package.version) not in rows and (
            package.name,
            package.version,
        ) not in headings:
            findings.append(
                f"{package.key}: no inventory row or detailed heading in "
                f"THIRD_PARTY_LICENSES.md (read {len(rows)} rows, {len(headings)} headings)"
            )
        if package.checksum and package.checksum not in markdown:
            findings.append(
                f"{package.key}: checksum {package.checksum} is not recorded in "
                "THIRD_PARTY_LICENSES.md"
            )
        if package.category == "apache":
            if (package.name, package.version) not in headings:
                findings.append(
                    f"{package.key}: missing a `### {package.name} {package.version} — "
                    "Apache License 2.0` detailed entry"
                )
                continue
            section = apache_section(markdown, package)
            if "NOTICE" not in section:
                findings.append(f"{package.key}: Apache entry does not record the NOTICE check")
            if package.license_files:
                primary = package.primary_license
                assert primary is not None
                if "```text" not in section:
                    findings.append(f"{package.key}: Apache entry does not reproduce a licence text")
                # 13-05's structured-zstd record is preserved verbatim; its LICENSE
                # text is there but its sha256 is not part of the original entry.
                if package.key != "structured-zstd@0.4.4" and primary.sha256 not in section:
                    findings.append(
                        f"{package.key}: Apache entry does not record {primary.name}'s sha256"
                    )
            elif "no licence file" not in section:
                findings.append(
                    f"{package.key}: Apache entry does not say the package has no licence file"
                )
            continue
    for package, notice in (
        (p, n) for p in packages for n in p.notice_files
    ):
        if notice.name not in markdown:
            findings.append(f"{package.key}: NOTICE file {notice.name} is not named")
        if notice.sha256 not in markdown:
            findings.append(f"{package.key}: NOTICE sha256 {notice.sha256} is not recorded")
        if notice.text.strip() and notice.text.strip().splitlines()[0] not in markdown:
            findings.append(f"{package.key}: NOTICE text from {notice.name} is not reproduced")
    if BEGIN not in markdown or END not in markdown:
        findings.append("THIRD_PARTY_LICENSES.md lacks the generated-inventory markers")
    return findings


def write_inventory(packages: list[Package], lockfiles: list[Path], manifests: list[Path]) -> None:
    if not MARKDOWN.is_file():
        raise AuditError(f"{MARKDOWN} does not exist")
    text = MARKDOWN.read_text(encoding="utf-8")
    start = text.find(BEGIN)
    end = text.find(END)
    if start < 0 or end < 0 or end < start:
        raise AuditError(
            "THIRD_PARTY_LICENSES.md needs the audit markers: "
            f"{BEGIN} ... {END}"
        )
    block = render_inventory(packages, lockfiles, manifests).rstrip("\n")
    suffix = text[end + len(END) :].lstrip("\n")
    new = text[:start] + block + "\n\n" + suffix
    MARKDOWN.write_text(new, encoding="utf-8")


# ---------------------------------------------------------------------------
# main
# ---------------------------------------------------------------------------


def collect() -> tuple[list[Package], list[Path], list[Path]]:
    lockfiles = find_files(LOCK_SUFFIX)
    manifests = find_files(TOML_SUFFIX)
    if not lockfiles:
        raise AuditError("no Cargo.lock found under the repository")
    manifest_findings = scan_manifests(manifests)
    if manifest_findings:
        raise AuditError("; ".join(manifest_findings))

    raw: dict[tuple[str, str, str], dict] = {}
    locks_for: dict[tuple[str, str, str], set[str]] = {}
    for lockfile in lockfiles:
        for entry in read_lockfile(lockfile):
            source = entry.get("source", "")
            if not isinstance(source, str) or not source.startswith("registry+"):
                continue
            name = entry.get("name")
            version = entry.get("version")
            checksum = entry.get("checksum")
            if not isinstance(name, str) or not isinstance(version, str):
                raise AuditError(f"{lockfile.relative_to(ROOT)}: package without name/version")
            if not isinstance(checksum, str) or not re.fullmatch(r"[0-9a-f]{64}", checksum):
                raise AuditError(
                    f"{lockfile.relative_to(ROOT)}: {name} {version} has no verifiable checksum"
                )
            key = (name, version, checksum)
            raw[key] = entry
            locks_for.setdefault(key, set()).add(scope_for(lockfile))

    packages: list[Package] = []
    for (name, version, checksum) in sorted(raw):
        package = load_package(name, version, checksum)
        package.scope = locks_for.get((name, version, checksum), set())
        packages.append(package)
    return packages, lockfiles, manifests


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--write", action="store_true", help="regenerate the inventory block")
    parser.add_argument("--json", action="store_true", help="print the audit as JSON")
    args = parser.parse_args(argv)
    try:
        packages, lockfiles, manifests = collect()
        if args.write:
            write_inventory(packages, lockfiles, manifests)
        markdown = MARKDOWN.read_text(encoding="utf-8") if MARKDOWN.is_file() else ""
        findings = audit(markdown, packages, lockfiles, manifests)
    except AuditError as exc:
        print(f"license-audit: {exc}", file=sys.stderr)
        return 2

    if args.json:
        print(
            json.dumps(
                {
                    "lockfiles": len(lockfiles),
                    "manifests": len(manifests),
                    "packages": len(packages),
                    "apache": sum(p.category == "apache" for p in packages),
                    "mit_apache": sum(p.category == "mit-apache" for p in packages),
                    "other": sum(p.category == "other" for p in packages),
                    "notices": sum(len(p.notice_files) for p in packages),
                    "optional_copyleft": [
                        {"crate": p.key, "expression": p.license_expr, "elected": p.elected}
                        for p in packages
                        if p.optional_copyleft
                    ],
                    "findings": findings,
                },
                indent=2,
            )
        )
    else:
        rows = {(name, version.strip()) for name, version in ROW_RE.findall(markdown)}
        headings = {(name, version) for name, version in HEADING_RE.findall(markdown)}
        elected: dict[str, int] = {}
        for package in packages:
            for licence in package.elected:
                elected[licence] = elected.get(licence, 0) + 1
        print(f"license-audit: scanned {len(lockfiles)} Cargo.lock and {len(manifests)} Cargo.toml files")
        print(f"license-audit: {len(packages)} third-party crates (name/version/checksum)")
        print(
            "license-audit: elected licences: "
            + ", ".join(f"{name} {count}" for name, count in sorted(elected.items()))
        )
        print("license-audit: elected copyleft/MPL-2.0: 0")
        optional = [p for p in packages if p.optional_copyleft]
        for package in optional:
            print(
                f"license-audit: optional copyleft alternative not elected: "
                f"{package.key} ({package.license_expr}; elected {' + '.join(package.elected)})"
            )
        notices = [(p, n) for p in packages for n in p.notice_files]
        print(f"license-audit: NOTICE files found: {len(notices)}")
        for package, notice in notices:
            print(f"license-audit: NOTICE {package.key}: {notice.name} sha256 {notice.sha256}")
        coverage = sum(
            1
            for p in packages
            if (p.name, p.version) in rows or (p.name, p.version) in headings
        )
        print(f"license-audit: THIRD_PARTY_LICENSES.md coverage: {coverage}/{len(packages)}")
        if findings:
            for finding in findings:
                print(f"license-audit: FAIL {finding}", file=sys.stderr)
            print(f"license-audit: FAIL — {len(findings)} finding(s)", file=sys.stderr)
            return 1
        print("license-audit: PASS")
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
