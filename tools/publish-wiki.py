#!/usr/bin/env python3
import argparse
import re
import shutil
from pathlib import Path
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs"
CANONICAL_DIRS = {
    "architecture", "configuration", "development", "desktop", "experiments",
    "history", "mesh", "protocols", "reference", "storage", "userland",
}
GENERATED_PAGES = {DOCS / "r9-nix-options-reference.md"}
LINK_RE = re.compile(r"!?\[[^\]]*\]\(([^)]+)\)")
CLICK_RE = re.compile(r"^(\s*click\s+[A-Za-z0-9_-]+\s+\")([^\"]+)(\".*)$", re.MULTILINE)
REF_RE = re.compile(r"^(\s*\[[^\]]+\]:\s*)(\S+)(.*)$", re.MULTILINE)
HTML_RE = re.compile(r"(\s(?:src|href)=\")([^\"]+)(\")", re.IGNORECASE)
SCHEME_RE = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")
IMAGE_SUFFIXES = {".png", ".jpg", ".jpeg", ".gif", ".svg"}
GROUP_TITLES = {
    "architecture": "Architecture and userland",
    "configuration": "Declarative systems",
    "development": "Development",
    "desktop": "Desktop",
    "experiments": "Experiments",
    "history": "History",
    "history/events": "Timeline events",
    "mesh": "Mesh and identity",
    "protocols": "Protocols",
    "reference": "Reference",
    "storage": "Storage",
    "userland": "Userland",
    "experiments/minimega": "Minimega",
    "experiments/minimega/suites": "Minimega suites",
}


def canonical_files():
    files = {DOCS / "README.md", *GENERATED_PAGES}
    for name in CANONICAL_DIRS:
        directory = DOCS / name
        if directory.exists():
            files.update(directory.rglob("*.md"))
    return sorted(files)


def wiki_name(path):
    relative = path.relative_to(DOCS)
    return "Home.md" if relative == Path("README.md") else str(relative).replace("/", "-")


def wiki_url(path):
    return wiki_name(path)[:-3]


def split_destination(raw):
    raw = raw.strip()
    if raw.startswith("<") and ">" in raw:
        end = raw.index(">")
        return raw[1:end], raw[end + 1:]
    parts = raw.split(maxsplit=1)
    return parts[0], "" if len(parts) == 1 else " " + parts[1]


def resolve(source, destination):
    target = ROOT / destination.lstrip("/") if destination.startswith("/") else source.parent / destination
    target = target.resolve()
    try:
        target.relative_to(ROOT)
    except ValueError as error:
        raise ValueError(f"{source.relative_to(ROOT)}: link leaves repository: {destination}") from error
    return target


def publish_link(source, raw, pages, repository, sha):
    destination, suffix = split_destination(raw)
    if not destination or destination.startswith("#") or SCHEME_RE.match(destination) or destination.startswith("//"):
        return raw
    path, separator, fragment = destination.partition("#")
    if not path:
        return raw
    path = unquote(path)
    target = resolve(source, path)
    if target in pages:
        return pages[target] + separator + fragment + suffix
    if target.is_dir():
        index = target / "README.md"
        if index in pages:
            return pages[index] + separator + fragment + suffix
        return f"https://github.com/{repository}/tree/{sha}/{target.relative_to(ROOT)}{separator}{fragment}{suffix}"
    if not target.exists():
        raise ValueError(f"{source.relative_to(ROOT)}: missing link target: {path}")
    relative = target.relative_to(ROOT)
    if target.suffix.lower() in IMAGE_SUFFIXES:
        if target.is_relative_to(DOCS / "img"):
            return f"https://raw.githubusercontent.com/wiki/{repository}/img/{target.name}{separator}{fragment}{suffix}"
        return f"https://github.com/{repository}/raw/{sha}/{relative}{separator}{fragment}{suffix}"
    return f"https://github.com/{repository}/blob/{sha}/{relative}{separator}{fragment}{suffix}"


def rewrite(source, text, pages, repository, sha):
    def inline(match):
        raw = match.group(1)
        return match.group(0).replace(raw, publish_link(source, raw, pages, repository, sha), 1)

    def click(match):
        return match.group(1) + publish_link(source, match.group(2), pages, repository, sha) + match.group(3)

    def reference(match):
        return match.group(1) + publish_link(source, match.group(2), pages, repository, sha) + match.group(3)

    def html(match):
        return match.group(1) + publish_link(source, match.group(2), pages, repository, sha) + match.group(3)

    text = LINK_RE.sub(inline, text)
    text = CLICK_RE.sub(click, text)
    text = REF_RE.sub(reference, text)
    return HTML_RE.sub(html, text)


def page_title(path):
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.startswith("# "):
            return line[2:].strip()
    return path.stem.replace("-", " ").title()


def sidebar(pages, repository, sha):
    lines = ["[Home](Home)", ""]
    groups = {}
    for source, url in pages.items():
        if source == DOCS / "README.md" or source in GENERATED_PAGES:
            continue
        relative = source.relative_to(DOCS)
        group = str(relative.parent)
        groups.setdefault(group, []).append((page_title(source), url))
    groups["configuration"].append(("Nix option reference (generated)", "r9-nix-options-reference"))
    for group in sorted(groups, key=lambda name: (name != "architecture", name)):
        lines.append(f"## {GROUP_TITLES.get(group, group.replace('-', ' ').title())}")
        lines.append("")
        for title, url in sorted(groups[group]):
            lines.append(f"- [{title}]({url})")
        lines.append("")
    lines.append("## Source")
    lines.append("")
    lines.append(f"- [Canonical docs at {sha[:7]}](https://github.com/{repository}/tree/{sha}/docs)")
    lines.append("- [Documentation guide](development-documentation)")
    lines.append("")
    return "\n".join(lines)


def validate_published(destination):
    errors = []
    for page in destination.glob("*.md"):
        text = page.read_text(encoding="utf-8")
        for pattern in (LINK_RE, CLICK_RE):
            for match in pattern.finditer(text):
                raw = match.group(1) if pattern is LINK_RE else match.group(2)
                destination_path, _ = split_destination(raw)
                if not destination_path or destination_path.startswith("#") or SCHEME_RE.match(destination_path) or destination_path.startswith("//"):
                    continue
                target = destination_path.split("#", 1)[0]
                if target and not (destination / f"{target}.md").is_file():
                    errors.append(f"{page.name}: {target}")
    if errors:
        raise ValueError("broken published wiki links: " + ", ".join(errors))


def main():
    parser = argparse.ArgumentParser(description="Publish the canonical docs wiki to a GitHub Wiki checkout")
    parser.add_argument("--destination", required=True, type=Path)
    parser.add_argument("--repository", required=True)
    parser.add_argument("--sha", required=True)
    args = parser.parse_args()

    destination = args.destination.resolve()
    destination.mkdir(parents=True, exist_ok=True)
    for child in destination.iterdir():
        if child.name == ".git":
            continue
        if child.is_dir():
            shutil.rmtree(child)
        else:
            child.unlink()

    sources = canonical_files()
    pages = {source: wiki_url(source) for source in sources}
    if len(set(pages.values())) != len(pages):
        raise ValueError("wiki page name collision")

    for source in sources:
        text = rewrite(source, source.read_text(encoding="utf-8"), pages, args.repository, args.sha)
        (destination / wiki_name(source)).write_text(text, encoding="utf-8")

    shutil.copytree(DOCS / "img", destination / "img")
    (destination / "_Sidebar.md").write_text(sidebar(pages, args.repository, args.sha) + "\n", encoding="utf-8")
    (destination / "_Footer.md").write_text(
        f"Canonical source: [r9/docs](https://github.com/{args.repository}/tree/{args.sha}/docs) · "
        f"Published from `{args.sha}`\n",
        encoding="utf-8",
    )
    validate_published(destination)
    print(f"wiki publish: prepared {len(sources)} pages in {destination}")


if __name__ == "__main__":
    main()
