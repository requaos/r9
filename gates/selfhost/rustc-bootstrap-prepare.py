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


def patch_blake3_r9(vendor):
    patched = 0
    if not os.path.isdir(vendor):
        return 0
    for name in sorted(os.listdir(vendor)):
        if not name.startswith('blake3-'):
            continue
        p = os.path.join(vendor, name, 'build.rs')
        if not os.path.isfile(p):
            continue
        text = open(p).read()
        old = """    if (is_arm() && is_neon())
        || (!is_no_neon() && !is_pure() && is_aarch64() && is_little_endian())
    {
        println!("cargo:rustc-cfg=blake3_neon");
        build_neon_c_intrinsics();
    }"""
        new = """    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "r9"
        && ((is_arm() && is_neon())
            || (!is_no_neon() && !is_pure() && is_aarch64() && is_little_endian()))
    {
        println!("cargo:rustc-cfg=blake3_neon");
        build_neon_c_intrinsics();
    }"""
        if new in text:
            continue
        if old not in text:
            raise SystemExit(f'{p}: blake3 neon anchor missing')
        # r9 cargo's rustc wrapper writes rlibs without native-lib bundling,
        # so use blake3's portable Rust backend instead of C intrinsics.
        open(p, 'w').write(text.replace(old, new, 1))
        patched += 1
    return patched


def patch_tracing_attributes_r9(vendor):
    patched = 0
    if not os.path.isdir(vendor):
        return 0
    for name in sorted(os.listdir(vendor)):
        if not name.startswith('tracing-attributes-'):
            continue
        crate = os.path.join(vendor, name)
        mp = os.path.join(crate, 'Cargo.toml')
        if not os.path.isfile(mp):
            continue
        text = open(mp).read()
        if re.search(r'^edition\s*=\s*"\d+"', text, re.M):
            text = re.sub(r'^edition\s*=\s*"\d+"', 'edition = "2024"', text, count=1, flags=re.M)
            text = re.sub(r'^rust-version\s*=\s*"\d+\.\d+\.\d+"', 'rust-version = "1.85.0"', text, count=1, flags=re.M)
            open(mp, 'w').write(text)
            patched += 1
        attr = os.path.join(crate, 'src', 'attr.rs')
        if os.path.isfile(attr):
            text = open(attr).read()
            orig = text
            text = text.replace(
                'pub(crate) fn target(&self) -> impl ToTokens {',
                'pub(crate) fn target(&self) -> impl ToTokens + use<> {')
            text = text.replace(
                'pub(crate) fn warnings(&self) -> impl ToTokens {',
                'pub(crate) fn warnings(&self) -> impl ToTokens + use<> {')
            text = text.replace(
                'Level::Path(ref pat) => tokens.extend(quote!(#pat)),',
                'Level::Path(pat) => tokens.extend(quote!(#pat)),')
            if text != orig:
                # r9 pipe proc-macro spans carry the proc-macro crate's
                # edition; tracing-attributes wraps caller bodies, so keep it
                # at edition 2024 for let chains, closures, and match ergonomics.
                open(attr, 'w').write(text)
                patched += 1
        expand = os.path.join(crate, 'src', 'expand.rs')
        if os.path.isfile(expand):
            text = open(expand).read()
            orig = text
            text = text.replace(
                'fields.0.iter().all(|Field { ref name, .. }| {',
                'fields.0.iter().all(|Field { name, .. }| {')
            if text != orig:
                open(expand, 'w').write(text)
                patched += 1
    return patched


def patch_rustc_llvm_wrapper(rust_root):
    p = os.path.join(rust_root, 'compiler', 'rustc_llvm', 'build.rs')
    if not os.path.isfile(p):
        return False
    text = open(p).read()
    old = """    rerun_if_changed_anything_in_dir(Path::new("llvm-wrapper"));
    cfg.file("llvm-wrapper/PassWrapper.cpp")
        .file("llvm-wrapper/RustWrapper.cpp")
        .file("llvm-wrapper/CoverageMappingWrapper.cpp")
        .file("llvm-wrapper/SymbolWrapper.cpp")
        .file("llvm-wrapper/Linker.cpp")
        .cpp(true)
        .cpp_link_stdlib(None) // we handle this below
        .compile("llvm-wrapper");"""
    new = """    rerun_if_changed_anything_in_dir(Path::new("llvm-wrapper"));
    #[cfg(target_os = "r9")]
    {
        // Native r9 clang sees 16-bit stat inodes, aliasing libc++ headers;
        // reuse the target llvm-wrapper archive built for Stage-1 instead.
        println!("cargo:rustc-link-search=native=/sys/src/r9/rustc-bootstrap/bin");
        println!("cargo:rustc-link-lib=static:-bundle=llvm-wrapper");
    }
    #[cfg(not(target_os = "r9"))]
    cfg.file("llvm-wrapper/PassWrapper.cpp")
        .file("llvm-wrapper/RustWrapper.cpp")
        .file("llvm-wrapper/CoverageMappingWrapper.cpp")
        .file("llvm-wrapper/SymbolWrapper.cpp")
        .file("llvm-wrapper/Linker.cpp")
        .cpp(true)
        .cpp_link_stdlib(None) // we handle this below
        .compile("llvm-wrapper");"""
    if new in text:
        pass
    elif old in text:
        text = text.replace(old, new, 1)
    else:
        raise SystemExit(f'{p}: rustc_llvm wrapper anchor missing')
    lib_old = '        println!("cargo:rustc-link-lib={kind}={name}");\n'
    lib_new = ('        #[cfg(target_os = "r9")]\n'
               '        let kind = if kind == "static" { "static:-bundle" } else { kind };\n'
               '        println!("cargo:rustc-link-lib={kind}={name}");\n')
    if lib_old in text:
        text = text.replace(lib_old, lib_new, 1)
    elif lib_new not in text:
        raise SystemExit(f'{p}: rustc_llvm link-lib anchor missing')
    open(p, 'w').write(text)
    return True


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


def patch_procmacro_span_ctxt(rust_root):
    p = os.path.join(rust_root, 'compiler', 'rustc_expand', 'src', 'proc_macro.rs')
    if not os.path.isfile(p):
        return False
    text = open(p).read()
    orig = text
    anchor = """    fn parse_stream(ecx: &ExtCtxt<'_>, code: String, span: Span) -> TokenStream {
"""
    if anchor not in text:
        raise SystemExit(f'{p}: r9 parse_stream anchor missing')
    if 'fn input_string(' not in text:
        helper = """    fn input_string(mut tokens: TokenStream) -> String {
        tokens.desugar_doc_comments();
        pprust::tts_to_string(&tokens)
    }

"""
        text = text.replace(anchor, helper + anchor, 1)
    if 'let span = ecx.with_call_site_ctxt(span);' not in text:
        repl = anchor + "        let span = ecx.with_call_site_ctxt(span);\n"
        text = text.replace(anchor, repl, 1)
    reps = [
        ('            let input = pprust::tts_to_string(&input);\n',
         '            let input = input_string(input);\n'),
        ('            let attribute = pprust::tts_to_string(&annotation);\n'
         '            let item = pprust::tts_to_string(&annotated);\n',
         '            let attribute = input_string(annotation);\n'
         '            let item = input_string(annotated);\n'),
        ('            let input = pprust::tts_to_string(&item.to_tokens());\n',
         '            let input = input_string(item.to_tokens());\n'),
    ]
    for a, b in reps:
        if a in text:
            text = text.replace(a, b, 1)
        elif b not in text:
            raise SystemExit(f'{p}: r9 input_string anchor missing: {a.strip()}')
    if text == orig:
        return False
    open(p, 'w').write(text)
    return True


def patch_archive_rename(rust_root):
    p = os.path.join(rust_root, 'compiler', 'rustc_codegen_ssa', 'src', 'back', 'archive.rs')
    if not os.path.isfile(p):
        return False
    text = open(p).read()
    old = """        fs::rename(archive_tmpfile_path, output)
            .map_err(|err| io_error_context("failed to rename archive file", err))?;"""
    new = """        #[cfg(target_os = "r9")]
        {
            // Plan 9's wstat rename stays within one directory; the archive
            // tempdir is a child of the output directory, so copy instead.
            let data = fs::read(&archive_tmpfile_path)
                .map_err(|err| io_error_context("failed to read archive temp file", err))?;
            fs::write(output, data)
                .map_err(|err| io_error_context("failed to write archive file", err))?;
            let _ = fs::remove_file(&archive_tmpfile_path);
        }
        #[cfg(not(target_os = "r9"))]
        {
            fs::rename(archive_tmpfile_path, output)
                .map_err(|err| io_error_context("failed to rename archive file", err))?;
        }"""
    if new in text:
        return False
    if old not in text:
        raise SystemExit(f'{p}: archive rename anchor missing')
    open(p, 'w').write(text.replace(old, new, 1))
    return True


def patch_fluent_r9(rust_root):
    p = os.path.join(rust_root, 'compiler', 'rustc_fluent_macro', 'src', 'fluent.rs')
    if not os.path.isfile(p):
        return False
    text = open(p).read()
    old = """    if path.is_absolute() {
        path.to_path_buf()
    } else {
        // `/a/b/c/foo/bar.rs` contains the current macro invocation"""
    new = """    if path.is_absolute() {
        path.to_path_buf()
    } else {
        #[cfg(target_os = "r9")]
        {
            // r9 pipe proc-macro spans do not carry a source file path;
            // fluent_messages! is invoked from each crate's src/lib.rs.
            if let Some(dir) = std::env::var_os("CARGO_MANIFEST_DIR") {
                let mut source_file_path = PathBuf::from(dir);
                source_file_path.push("src");
                source_file_path.push(path);
                return source_file_path;
            }
        }
        // `/a/b/c/foo/bar.rs` contains the current macro invocation"""
    if new in text:
        return False
    if old not in text:
        raise SystemExit(f'{p}: fluent path anchor missing')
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
    ta = patch_tracing_attributes_r9(vendor)
    b3 = patch_blake3_r9(vendor)
    helper = patch_procmacro_helper_meta(rust_root)
    span = patch_procmacro_span_ctxt(rust_root)
    llvmw = patch_rustc_llvm_wrapper(rust_root)
    archive = patch_archive_rename(rust_root)
    fluent = patch_fluent_r9(rust_root)
    print(f'patched manifests: {n} vendor-sources={vp} tracing-attrs={int(ta)} blake3={int(b3)} helper-meta={int(helper)} span-ctxt={int(span)} llvm-wrapper={int(llvmw)} archive-rename={int(archive)} fluent-r9={int(fluent)}')


if __name__ == '__main__':
    main()
