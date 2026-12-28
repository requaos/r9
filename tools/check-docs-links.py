#!/usr/bin/env python3
import re
import sys
from collections import deque
from pathlib import Path
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs"
ENTRY = DOCS / "README.md"
CANONICAL_DIRS = {
    "architecture", "configuration", "development", "desktop", "experiments",
    "history", "mesh", "protocols", "reference", "storage", "userland",
}
LINK_RE = re.compile(r"!?\[[^\]]*\]\(([^)]+)\)")
CLICK_RE = re.compile(r"^\s*click\s+[A-Za-z0-9_-]+\s+\"([^\"]+)\"", re.MULTILINE)
SCHEME_RE = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")


def canonical_files():
    files = {ENTRY}
    for name in CANONICAL_DIRS:
        directory = DOCS / name
        if directory.exists():
            files.update(directory.rglob("*.md"))
    return sorted(files)


def destination(raw):
    raw = raw.strip()
    if raw.startswith("<") and ">" in raw:
        raw = raw[1:raw.index(">")]
    else:
        raw = raw.split(maxsplit=1)[0]
    raw = unquote(raw)
    if not raw or raw.startswith("#") or SCHEME_RE.match(raw) or raw.startswith("//"):
        return None
    return raw.split("#", 1)[0]


def resolve(source, raw):
    target = ROOT / raw.lstrip("/") if raw.startswith("/") else source.parent / raw
    target = target.resolve()
    try:
        target.relative_to(ROOT)
    except ValueError:
        return None, "outside repository"
    candidates = [target]
    if not target.suffix:
        candidates.extend([target.with_suffix(".md"), target / "README.md"])
    for candidate in candidates:
        if candidate.is_file():
            return candidate, None
        if candidate.is_dir():
            return candidate, None
    return None, "missing target"


def links(source, text):
    for match in LINK_RE.finditer(text):
        raw = destination(match.group(1))
        if raw:
            yield raw
    for match in CLICK_RE.finditer(text):
        raw = destination(match.group(1))
        if raw:
            yield raw


def main():
    errors = []
    graph = {}
    files = canonical_files()
    for source in files:
        text = source.read_text(encoding="utf-8")
        if text.count("```mermaid") != len(re.findall(r"^```mermaid\s*$", text, re.MULTILINE)):
            errors.append(f"{source.relative_to(ROOT)}: malformed Mermaid opening fence")
        in_mermaid = False
        for line_number, line in enumerate(text.splitlines(), 1):
            if line.strip() == "```mermaid":
                if in_mermaid:
                    errors.append(f"{source.relative_to(ROOT)}:{line_number}: nested Mermaid fence")
                in_mermaid = True
            elif line.strip() == "```" and in_mermaid:
                in_mermaid = False
        if in_mermaid:
            errors.append(f"{source.relative_to(ROOT)}: unclosed Mermaid fence")
        resolved_links = []
        for raw in links(source, text):
            target, error = resolve(source, raw)
            if error:
                errors.append(f"{source.relative_to(ROOT)}: {raw}: {error}")
            elif target:
                resolved_links.append(target)
        graph[source.resolve()] = resolved_links

    reachable = {ENTRY.resolve()}
    queue = deque([ENTRY.resolve()])
    while queue:
        source = queue.popleft()
        for target in graph.get(source, []):
            target = target.resolve()
            if target in graph and target not in reachable:
                reachable.add(target)
                queue.append(target)
    for source in files:
        if source.resolve() not in reachable:
            errors.append(f"{source.relative_to(ROOT)}: unreachable from docs/README.md")

    if errors:
        print("\n".join(f"error: {error}" for error in errors))
        print(f"docs check: {len(errors)} error(s) across {len(files)} canonical pages")
        return 1
    print(f"docs check: {len(files)} canonical pages, all links valid and reachable")
    return 0


if __name__ == "__main__":
    sys.exit(main())
