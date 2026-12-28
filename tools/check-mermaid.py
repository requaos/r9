#!/usr/bin/env python3
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs"
CANONICAL_DIRS = {
    "architecture", "configuration", "development", "desktop", "experiments",
    "history", "mesh", "protocols", "reference", "storage", "userland",
}
BLOCK_RE = re.compile(r"^```mermaid\s*\n(.*?)^```\s*$", re.MULTILINE | re.DOTALL)


def canonical_files():
    files = {DOCS / "README.md"}
    for name in CANONICAL_DIRS:
        directory = DOCS / name
        if directory.exists():
            files.update(directory.rglob("*.md"))
    return sorted(files)


def main():
    diagrams = []
    for page in canonical_files():
        for block in BLOCK_RE.findall(page.read_text(encoding="utf-8")):
            diagrams.append((page, block))
    if not diagrams:
        print("mermaid check: no diagrams found", file=sys.stderr)
        return 1

    with tempfile.TemporaryDirectory(prefix="r9-mermaid-") as temporary:
        work = Path(temporary)
        for index, (page, block) in enumerate(diagrams, 1):
            source = work / f"diagram-{index:03d}.mmd"
            rendered = work / f"diagram-{index:03d}.svg"
            source.write_text(block, encoding="utf-8")
            result = subprocess.run(
                [
                    "npx", "--yes", "@mermaid-js/mermaid-cli@12.2.0",
                    "-p", "tools/mermaid-puppeteer-config.json",
                    "-i", str(source), "-o", str(rendered),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            if result.returncode or not rendered.is_file():
                print(f"error: {page.relative_to(ROOT)}: Mermaid diagram {index} failed to render", file=sys.stderr)
                print(result.stdout, file=sys.stderr)
                print(result.stderr, file=sys.stderr)
                return 1
            if index % 25 == 0:
                print(f"mermaid check: rendered {index}/{len(diagrams)}")
    print(f"mermaid check: {len(diagrams)} diagrams rendered successfully")
    return 0


if __name__ == "__main__":
    sys.exit(main())
