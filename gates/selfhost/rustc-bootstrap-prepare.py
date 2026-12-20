#!/usr/bin/env python3
"""Patch staged Cargo manifests to keep r9's 1024-slot error table from
filling during Cargo workspace/vendor resolution (cargo probes missing
auto-discovered target/readme/build paths with path-tagged errors)."""
import hashlib
import json
import os
import re
import sys
import tomllib


def insert_after_section(text, section, lines):
    pat = re.compile(r'^' + re.escape(section) + r'\s*$', re.M)
    m = pat.search(text)
    if not m:
        return None
    pos = m.end()
    if pos < len(text) and text[pos] == '\n':
        pos += 1
    return text[:pos] + '\n'.join(lines) + ('\n' if lines else '') + text[pos:]


def patch_manifest(manifest, update_checksum=False, strip_targets=False):
    crate_dir = os.path.dirname(manifest)
    text = open(manifest).read()
    if strip_targets:
        kept = []
        skip = False
        for line in text.splitlines(keepends=True):
            stripped = line.strip()
            if re.match(r'^\[\[(bin|example|test|bench)\]\]$', stripped):
                skip = True
                continue
            if skip and stripped.startswith('['):
                skip = False
            if not skip:
                kept.append(line)
        text = ''.join(kept)
    data = tomllib.loads(text)
    pkg = data.get('package')
    if not pkg:
        return False
    lib = data.get('lib')
    lib_add = []
    norm_lib = False
    if isinstance(lib, dict):
        name = lib.get('name')
        path = lib.get('path')
        if not name:
            lib_add.append(f'name = "{pkg["name"].replace("-", "_")}"')
        if not path:
            for cand in ('src/lib.rs', 'lib.rs'):
                if os.path.exists(os.path.join(crate_dir, cand)):
                    path = cand
                    break
            if path:
                lib_add.append(f'path = "{path}"')
        has_name = bool(name) or any(x.startswith('name =') for x in lib_add)
        has_path = bool(path) or any(x.startswith('path =') for x in lib_add)
        norm_lib = has_name and has_path
    elif lib is None and os.path.exists(os.path.join(crate_dir, 'src', 'lib.rs')):
        sec = '[lib]\nname = "%s"\npath = "src/lib.rs"' % pkg['name'].replace('-', '_')
        if pkg.get('proc-macro') is True or pkg.get('proc_macro') is True:
            sec += '\nproc-macro = true'
        if text and not text.endswith('\n'):
            text += '\n'
        text += '\n' + sec + '\n'
        norm_lib = True
    if lib_add:
        nt = insert_after_section(text, '[lib]', lib_add)
        if nt is None:
            raise SystemExit(f'{manifest}: [lib] section missing')
        text = nt
    add = []
    has_src_lib = os.path.exists(os.path.join(crate_dir, 'src', 'lib.rs'))
    if 'autolib' not in pkg and (norm_lib or (lib is None and not has_src_lib)):
        add.append('autolib = false')
    has_bin = bool(data.get('bin'))
    has_main = os.path.exists(os.path.join(crate_dir, 'src', 'main.rs'))
    has_bin_dir = os.path.isdir(os.path.join(crate_dir, 'src', 'bin'))
    if 'autobins' not in pkg and not has_bin and not has_main and not has_bin_dir:
        add.append('autobins = false')
    for key in ('autoexamples', 'autotests', 'autobenches'):
        if key not in pkg:
            add.append(f'{key} = false')
    if 'readme' not in pkg:
        add.append('readme = false')
    has_build = os.path.exists(os.path.join(crate_dir, 'build.rs'))
    if 'build' not in pkg and not has_build:
        add.append('build = false')
    if add:
        nt = insert_after_section(text, '[package]', add)
        if nt is None:
            raise SystemExit(f'{manifest}: [package] section missing')
        text = nt
    tomllib.loads(text)
    open(manifest, 'w').write(text)
    if update_checksum:
        ckp = os.path.join(crate_dir, '.cargo-checksum.json')
        if os.path.exists(ckp):
            ck = json.load(open(ckp))
            ck['files'] = {}
            open(ckp, 'w').write(json.dumps(ck))
    return True


def patch_dir(path, update_checksum, recursive=False, strip_targets=False):
    if not os.path.isdir(path):
        return 0
    count = 0
    if os.path.isfile(os.path.join(path, 'Cargo.toml')):
        if patch_manifest(os.path.join(path, 'Cargo.toml'), update_checksum, strip_targets):
            count += 1
        return count
    for name in sorted(os.listdir(path)):
        p = os.path.join(path, name)
        if os.path.isdir(p):
            tp = os.path.join(p, 'Cargo.toml')
            if os.path.isfile(tp):
                if patch_manifest(tp, update_checksum, strip_targets):
                    count += 1
            elif recursive:
                count += patch_dir(p, update_checksum, recursive, strip_targets)
    return count


def patch_vendor_sources(vendor):
    patched = 0
    if not os.path.isdir(vendor):
        return 0
    for name in sorted(os.listdir(vendor)):
        if not name.startswith('cc-'):
            continue
        tf = os.path.join(vendor, name, 'src', 'tempfile.rs')
        if not os.path.isfile(tf):
            continue
        lines = open(tf).read().splitlines(keepends=True)
        changed = False
        for i, line in enumerate(lines):
            if (line.startswith('#[cfg(not(any(') and 'unix' in line
                    and 'windows' in line and 'target_os = "r9"' not in line
                    and line.rstrip().endswith(')))]')):
                lines[i] = line.rstrip()[:-4] + ', target_os = "r9")))]\n'
                changed = True
                break
        if changed:
            open(tf, 'w').write(''.join(lines))
            patched += 1
    return patched


def patch_procmacro_helper_meta(rust_root):
    p = os.path.join(rust_root, 'compiler', 'rustc_metadata', 'src', 'rmeta', 'encoder.rs')
    if not os.path.isfile(p):
        return False
    text = open(p).read()
    old = """    let mut should_encode = false;
    if let hir::Attribute::Parsed(p) = attr
        && p.encode_cross_crate() == EncodeCrossCrate::No
    {"""
    new = """    let mut should_encode = false;
    if let hir::Attribute::Parsed(AttributeKind::ProcMacroDerive { .. }) = attr {
        // r9 pipe proc-macros have no dylib ProcMacro table, so helper attrs
        // must travel in rmeta to downstream crates.
        should_encode = true;
    } else if let hir::Attribute::Parsed(p) = attr
        && p.encode_cross_crate() == EncodeCrossCrate::No
    {"""
    if new in text:
        return False
    if old not in text:
        raise SystemExit(f'{p}: ProcMacroDerive encode anchor missing')
    open(p, 'w').write(text.replace(old, new, 1))
    return True


def main():
    if len(sys.argv) != 4 or sys.argv[1] != 'patch':
        raise SystemExit('usage: rustc-bootstrap-prepare.py patch <vendor> <rust-root>')
    vendor, rust_root = sys.argv[2:4]
    n = patch_dir(vendor, True, strip_targets=True)
    vp = patch_vendor_sources(vendor)
    for sub in ('compiler', 'src/rustc-std-workspace', 'target-stage0-vendor'):
        n += patch_dir(os.path.join(rust_root, sub), False)
    helper = patch_procmacro_helper_meta(rust_root)
    print(f'patched manifests: {n} vendor-sources={vp} helper-meta={int(helper)}')


if __name__ == '__main__':
    main()
