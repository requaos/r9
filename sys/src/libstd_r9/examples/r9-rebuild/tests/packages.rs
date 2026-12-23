use std::fs;
use std::path::{Path, PathBuf};

use r9_nixcfg::{MemoryLoader, evaluate_node_config};
use r9_pkgstore::{
    PkgArch, PkgIndex, PkgRecord, SourceTree, TreeEntry, blake3_hash, blake3_hex, encode_hex,
    public_key_from_seed,
};
use r9_rebuild::generation::GenerationRoot;
use r9_rebuild::run_cli;

const SEED: [u8; 32] = [0x42u8; 32];
const ARCH_CASES: &[(&str, PkgArch)] = &[
    ("x86_64", PkgArch::Amd64),
    ("aarch64", PkgArch::Arm64),
];

fn score(tag: u8) -> [u8; 32] {
    [tag; 32]
}

fn temp_root(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "r9-rebuild-pkg-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn config_with_packages(initrd: &[&str], system: &[&str], sources: &[&str]) -> String {
    let quote_list = |names: &[&str]| {
        names.iter().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(" ")
    };
    let source_line = if sources.is_empty() {
        String::new()
    } else {
        format!(
            "          environment.sourceTrees = [ {} ];\n",
            quote_list(sources)
        )
    };
    format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "pkg01"; domain = "acme.r9"; }};
          mesh.authority = {{
            enable = true;
            mode = "standalone";
            rootCaPub = "{}";
          }};
          boot.initrd.packages = [ {} ];
          environment.systemPackages = [ {} ];
          {source_line}          services.cpu.enable = true;
          services.venti = {{
            enable = true;
            arenas = [ "/dev/sd0/arenas" ];
            index = [ "/dev/sd0/isect" ];
          }};
          system.pkgIndex = "/cfg/r9/pkgs.idx";
          system.stateVersion = "2026.12";
        }}
        "#,
        encode_hex(&public_key_from_seed(&SEED)),
        quote_list(initrd),
        quote_list(system),
    )
}

fn config_with_sources(sources: &[&str]) -> String {
    config_with_packages(&["boot"], &["migd"], sources)
}

fn config() -> String {
    config_with_sources(&[])
}

fn evaluate_config(arch: &str, text: &str) -> r9_nixcfg::EvaluatedGeneration {
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/configuration.nix", text);
    evaluate_node_config(&loader, "/cfg/r9/configuration.nix", arch).expect("config")
}

fn evaluate_with_sources(arch: &str, sources: &[&str]) -> r9_nixcfg::EvaluatedGeneration {
    evaluate_config(arch, &config_with_sources(sources))
}

fn evaluate(arch: &str) -> r9_nixcfg::EvaluatedGeneration {
    evaluate_with_sources(arch, &[])
}

fn base_entries(
    arch: PkgArch,
    migd_version: &str,
    migd_score: [u8; 32],
    boot_version: &str,
    boot_score: [u8; 32],
) -> Vec<PkgRecord> {
    vec![
        PkgRecord::new(
            "boot",
            boot_version,
            arch,
            boot_score,
            "initrd",
            vec!["/<objtype>/bin/boot".to_owned()],
            "",
        ),
        PkgRecord::new(
            "beacon",
            "0.1.0",
            arch,
            score(0x88),
            "system",
            vec!["/<objtype>/bin/beacon".to_owned()],
            "",
        ),
        PkgRecord::new(
            "cpusrv",
            "0.1.0",
            arch,
            score(0x99),
            "system",
            vec![
                "/<objtype>/bin/cpusrv".to_owned(),
                "/<objtype>/bin/cpu".to_owned(),
                "/<objtype>/bin/import".to_owned(),
            ],
            "",
        ),
        PkgRecord::new(
            "exportfs",
            "0.1.0",
            arch,
            score(0xaa),
            "system",
            vec!["/<objtype>/bin/exportfs".to_owned()],
            "",
        ),
        PkgRecord::new(
            "discover",
            "0.1.0",
            arch,
            score(0xbb),
            "system",
            vec!["/<objtype>/bin/discover".to_owned()],
            "",
        ),
        PkgRecord::new(
            "domd",
            "0.1.0",
            arch,
            score(0xcc),
            "system",
            vec!["/<objtype>/bin/domd".to_owned()],
            "",
        ),
        PkgRecord::new(
            "migd",
            migd_version,
            arch,
            migd_score,
            "system",
            vec!["/<objtype>/bin/migd".to_owned()],
            "",
        ),
        PkgRecord::new(
            "migctl",
            "0.1.0",
            arch,
            score(0x33),
            "system",
            vec!["/<objtype>/bin/migctl".to_owned()],
            "",
        ),
        PkgRecord::new(
            "ventisrv",
            "0.1.0",
            arch,
            score(0x66),
            "system",
            vec!["/<objtype>/bin/ventisrv".to_owned()],
            "",
        ),
        PkgRecord::new(
            "r9-git",
            "0.1.0",
            arch,
            score(0x77),
            "system",
            vec!["/<objtype>/bin/r9-git".to_owned(), "/bin/git".to_owned()],
            "",
        ),
    ]
}

fn write_index_entries(root: &Path, arch: PkgArch, entries: Vec<PkgRecord>) {
    let index = PkgIndex::new(arch, 1_700_000_000, entries)
        .unwrap()
        .signed(&SEED)
        .unwrap();
    let path = root.join("cfg/r9/pkgs.idx");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, index.encode().unwrap()).unwrap();
}

fn write_index(
    root: &Path,
    arch: PkgArch,
    migd_version: &str,
    migd_score: [u8; 32],
    boot_version: &str,
    boot_score: [u8; 32],
) {
    write_index_entries(
        root,
        arch,
        base_entries(arch, migd_version, migd_score, boot_version, boot_score),
    );
}

fn source_record(
    arch: PkgArch,
    name: &str,
    entries: Vec<TreeEntry>,
) -> (PkgRecord, Vec<u8>) {
    let tree = SourceTree::new(entries).expect("valid source tree");
    let bytes = tree.encode();
    let tree_score = blake3_hash(&bytes);
    let record = PkgRecord::new(
        name,
        "0.0.0",
        arch,
        tree_score,
        "source",
        Vec::new(),
        encode_hex(&tree_score),
    );
    (record, bytes)
}

fn store_blob(root: &Path, record: &PkgRecord, bytes: &[u8]) {
    let store = root.join("cfg/r9/pkgs-store");
    fs::create_dir_all(&store).unwrap();
    fs::write(store.join(record.score_hex()), bytes).unwrap();
}

fn store_binary_blobs(root: &Path) {
    let store = root.join("cfg/r9/pkgs-store");
    fs::create_dir_all(&store).unwrap();
    for tag in [0x11u8, 0x22, 0x33, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc] {
        fs::write(store.join(encode_hex(&score(tag))), [tag; 64]).unwrap();
    }
}

fn source_fixtures(arch: PkgArch) -> Vec<(PkgRecord, Vec<u8>, Vec<(&'static str, &'static [u8])>)> {
    let mut records = Vec::new();
    let unicode_font: &[u8] = b"17 14\n0x0000 0x00FF latin1.9\n";
    let fixed_font: &[u8] = b"13 10\n0x0000 0x00FF 6x13.0000\n";
    let latin1: &[u8] = b"latin1-subfont";
    let cyrillic: &[u8] = b"cyrillic-subfont";
    let fixed_subfont: &[u8] = b"10x20-0500-subfont";
    let jis: &[u8] = b"jis3000-subfont";
    let shinonome: &[u8] = b"k12-3000-subfont";
    let fonts = source_record(
        arch,
        "r9-fonts",
        vec![
            TreeEntry::dir("bit", 0o755),
            TreeEntry::dir("bit/fixed", 0o755),
            TreeEntry::dir("bit/jis", 0o755),
            TreeEntry::dir("bit/lucm", 0o755),
            TreeEntry::dir("bit/misc", 0o755),
            TreeEntry::dir("bit/shinonome", 0o755),
            TreeEntry::file("bit/lucm/unicode.9.font", 0o644, unicode_font.to_vec()),
            TreeEntry::file("bit/fixed/unicode.6x13.font", 0o644, fixed_font.to_vec()),
            TreeEntry::file("bit/lucm/latin1.9", 0o644, latin1.to_vec()),
            TreeEntry::file("bit/misc/cyrillic.9", 0o644, cyrillic.to_vec()),
            TreeEntry::file("bit/fixed/10x20.0500", 0o644, fixed_subfont.to_vec()),
            TreeEntry::file("bit/jis/jis3000.16", 0o644, jis.to_vec()),
            TreeEntry::file("bit/shinonome/k12.3000", 0o644, shinonome.to_vec()),
        ],
    );
    records.push((
        fonts.0,
        fonts.1,
        vec![
            ("lib/font/bit/lucm/unicode.9.font", unicode_font),
            ("lib/font/bit/fixed/unicode.6x13.font", fixed_font),
            ("lib/font/bit/lucm/latin1.9", latin1),
            ("lib/font/bit/misc/cyrillic.9", cyrillic),
            ("lib/font/bit/fixed/10x20.0500", fixed_subfont),
            ("lib/font/bit/jis/jis3000.16", jis),
            ("lib/font/bit/shinonome/k12.3000", shinonome),
        ],
    ));
    let nerd = source_record(
        arch,
        "r9-nerd-fonts",
        vec![TreeEntry::file(
            "tiny-primary.ttf",
            0o644,
            b"\x00\x01\x00\x00primary-ttf".to_vec(),
        )],
    );
    records.push((
        nerd.0,
        nerd.1,
        vec![("lib/font/ttf/tiny-primary.ttf", b"\x00\x01\x00\x00primary-ttf".as_slice())],
    ));
    let wallpapers = source_record(
        arch,
        "r9-wallpapers",
        vec![TreeEntry::file(
            "test-shore.png",
            0o644,
            b"\x89PNG\r\n\x1a\nshore".to_vec(),
        )],
    );
    records.push((
        wallpapers.0,
        wallpapers.1,
        vec![("lib/wallpaper/test-shore.png", b"\x89PNG\r\n\x1a\nshore".as_slice())],
    ));
    let man = source_record(
        arch,
        "r9-man",
        vec![
            TreeEntry::dir("1", 0o755),
            TreeEntry::file("1/r9-rebuild", 0o644, b"man page bytes".to_vec()),
        ],
    );
    records.push((man.0, man.1, vec![("sys/man/1/r9-rebuild", b"man page bytes".as_slice())]));
    let source = source_record(
        arch,
        "r9-src",
        vec![
            TreeEntry::dir("r9-pkgstore", 0o755),
            TreeEntry::file(
                "r9-pkgstore/Cargo.toml",
                0o644,
                b"[package]\nname = \"r9-pkgstore\"\n".to_vec(),
            ),
            TreeEntry::file("build.sh", 0o755, b"#!/bin/sh\n".to_vec()),
        ],
    );
    records.push((
        source.0,
        source.1,
        vec![
            (
                "sys/src/r9/r9-pkgstore/Cargo.toml",
                b"[package]\nname = \"r9-pkgstore\"\n".as_slice(),
            ),
            ("sys/src/r9/build.sh", b"#!/bin/sh\n".as_slice()),
        ],
    ));
    let libstd = source_record(
        arch,
        "libstd-r9-src",
        vec![TreeEntry::file("README.md", 0o644, b"libstd readme".to_vec())],
    );
    records.push((
        libstd.0,
        libstd.1,
        vec![("sys/src/libstd_r9/README.md", b"libstd readme".as_slice())],
    ));
    records
}

fn unit_hash(compiled: &r9_rebuild::generation::CompiledGeneration, id: &str) -> String {
    compiled.units.iter().find(|unit| unit.id == id).expect(id).unit_hash.clone()
}

#[test]
fn package_upgrade_changes_only_upgraded_daemon_and_rollback_restores_v1() {
    for &(arch_name, pkg_arch) in ARCH_CASES {
        let objtype = pkg_arch.as_str();
        let root = temp_root(&format!("lifecycle-{arch_name}"));
        write_index(&root, pkg_arch, "0.1.0", score(0x11), "1.0.0", score(0x22));
        let gens = GenerationRoot::new(&root).with_stub_blobs();
        let evaluated = evaluate(arch_name);

        let gen1 = gens.write_generation(&evaluated, false, 10).expect("gen1");
        let gen1_dir = gens.gen_path(1);
        let lock1 = fs::read_to_string(gen1_dir.join("pkgs.lock")).unwrap();
        assert!(lock1.contains(&format!("migd 0.1.0 {}", encode_hex(&score(0x11)))), "{lock1}");
        assert!(lock1.contains("migctl 0.1.0"));
        assert!(lock1.contains("ventisrv 0.1.0"));
        assert!(lock1.contains("cpusrv 0.1.0"));
        assert!(lock1.contains("exportfs 0.1.0"));
        assert!(lock1.contains("beacon 0.1.0"));
        assert!(lock1.contains("boot 1.0.0"));
        let gc1 = fs::read_to_string(gen1_dir.join("gc-roots.scores")).unwrap();
        assert!(gc1.contains(&encode_hex(&score(0x11))));
        assert!(gc1.contains(&encode_hex(&score(0x33))));
        assert!(gen1_dir.join("pkg-manifest.txt").is_file());
        let v1_bin = gen1_dir.join(format!("sw/{objtype}/bin/migd"));
        let v1_bytes = fs::read(&v1_bin).expect("realized migd v1");
        let v1_hash = blake3_hex(&v1_bytes);
        assert!(gen1_dir.join(format!("sw/{objtype}/bin/migctl")).is_file());
        assert!(gen1_dir.join(format!("sw/{objtype}/bin/cpu")).is_file());
        assert!(gen1_dir.join(format!("sw/{objtype}/bin/import")).is_file());
        assert!(gen1_dir.join(format!("sw/{objtype}/bin/boot")).is_file());
        assert!(gen1.initrd_rebuild_required, "first generation stages initrd.paq");
        assert!(gen1_dir.join("initrd.paq").is_file());
        let initrd1 = gen1.initrd_digest.clone().expect("initrd digest");

        let migd1 = unit_hash(&gen1, "migd");
        let venti1 = unit_hash(&gen1, "venti");
        let discover1 = unit_hash(&gen1, "discover");

        write_index(&root, pkg_arch, "0.2.0", score(0x44), "1.0.0", score(0x22));
        let gen2 = gens.write_generation(&evaluated, false, 10).expect("gen2");
        let lock2 = fs::read_to_string(gens.gen_path(2).join("pkgs.lock")).unwrap();
        assert!(lock2.contains(&format!("migd 0.2.0 {}", encode_hex(&score(0x44)))), "{lock2}");
        let v2_bytes = fs::read(gens.gen_path(2).join(format!("sw/{objtype}/bin/migd"))).unwrap();
        assert_ne!(blake3_hex(&v2_bytes), v1_hash);
        assert_ne!(unit_hash(&gen2, "migd"), migd1, "migd digest upgrade restarts migd");
        assert_eq!(unit_hash(&gen2, "venti"), venti1, "unchanged daemon stays running");
        assert_eq!(unit_hash(&gen2, "discover"), discover1);
        assert!(!gen2.initrd_rebuild_required, "initrd packages unchanged");
        assert_eq!(gen2.initrd_digest.as_deref(), Some(initrd1.as_str()));
        assert!(!gens.gen_path(2).join("initrd.paq").exists());

        write_index(&root, pkg_arch, "0.2.0", score(0x44), "1.1.0", score(0x55));
        let gen3 = gens.write_generation(&evaluated, false, 10).expect("gen3");
        assert!(gen3.initrd_rebuild_required, "boot score change rebuilds initrd.paq");
        assert!(gens.gen_path(3).join("initrd.paq").is_file());
        assert_ne!(gen3.initrd_digest.as_deref(), Some(initrd1.as_str()));

        gens.write_current(2).unwrap();
        let listed = run_cli(&[
            "generations".to_owned(),
            "--root".to_owned(),
            root.to_string_lossy().into_owned(),
        ])
        .unwrap();
        assert!(
            listed.iter().any(|line| line.contains("gen-0002")
                && line.contains("packages=10")
                && line.contains(&format!("arch={arch_name}"))
                && line.contains("initrd=")),
            "{listed:?}"
        );

        let rolled = run_cli(&[
            "rollback".to_owned(),
            "--root".to_owned(),
            root.to_string_lossy().into_owned(),
            "--to".to_owned(),
            "gen-0001".to_owned(),
        ])
        .unwrap();
        assert!(rolled[0].starts_with("Rolled back to gen-0001"), "{rolled:?}");
        assert_eq!(gens.read_current(), Some(1));
        let restored = fs::read(gens.gen_path(1).join(format!("sw/{objtype}/bin/migd"))).unwrap();
        assert_eq!(blake3_hex(&restored), v1_hash, "rollback restores bit-exact v1 binary");
        fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn local_pkgs_idx_is_used_and_tampering_fails_closed() {
    for &(arch_name, pkg_arch) in ARCH_CASES {
        let root = temp_root(&format!("local-{arch_name}"));
        let mut loader = MemoryLoader::new();
        loader.insert(
            "/cfg/r9/configuration.nix",
            config().replace("system.pkgIndex = \"/cfg/r9/pkgs.idx\";", ""),
        );
        let evaluated =
            evaluate_node_config(&loader, "/cfg/r9/configuration.nix", arch_name).unwrap();
        write_index(&root, pkg_arch, "0.1.0", score(0x11), "1.0.0", score(0x22));
        let gens = GenerationRoot::new(&root).with_stub_blobs();
        let compiled = gens.write_generation(&evaluated, false, 10).expect("local index");
        assert_eq!(compiled.package_count, 10);
        assert!(gens.gen_path(1).join("pkgs.lock").is_file());

        let idx_path = root.join("cfg/r9/pkgs.idx");
        let mut text = fs::read_to_string(&idx_path).unwrap();
        let last = text.pop().unwrap();
        text.push(if last == '0' { '1' } else { '0' });
        fs::write(&idx_path, text).unwrap();
        let err = gens.write_generation(&evaluated, false, 10).unwrap_err();
        assert!(err.to_string().contains("signature"), "{err}");
        fs::remove_dir_all(&root).unwrap();
    }
}

/// The store holds every blob but `migd`'s: the generation is not written
/// around a placeholder, and the error says which blob is missing.
#[test]
fn a_missing_package_blob_is_an_error_naming_score_package_and_bin() {
    for &(arch_name, pkg_arch) in ARCH_CASES {
        let objtype = pkg_arch.as_str();
        let root = temp_root(&format!("missing-{arch_name}"));
        write_index(&root, pkg_arch, "0.1.0", score(0x11), "1.0.0", score(0x22));
        let store = root.join("cfg/r9/pkgs-store");
        fs::create_dir_all(&store).unwrap();
        for tag in [0x22u8, 0x33, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc] {
            fs::write(store.join(encode_hex(&score(tag))), [tag; 64]).unwrap();
        }
        let evaluated = evaluate(arch_name);
        let gens = GenerationRoot::new(&root);

        let error = gens.write_generation(&evaluated, false, 10).unwrap_err();
        let text = error.to_string();
        assert!(text.contains(&encode_hex(&score(0x11))), "the score: {text}");
        assert!(text.contains("migd 0.1.0"), "the package: {text}");
        assert!(text.contains("/<objtype>/bin/migd"), "the bin: {text}");
        assert!(gens.list().is_empty(), "nothing is staged: {:?}", gens.list());

        // The host tests' allowance: the placeholder, as it has been.
        let stubs = GenerationRoot::new(&root).with_stub_blobs();
        stubs.write_generation(&evaluated, false, 10).expect("staged with placeholders");
        let stub =
            fs::read_to_string(gens.gen_path(1).join(format!("sw/{objtype}/bin/migd"))).unwrap();
        assert!(
            stub.starts_with(&format!("R9PKGBIN01\nscore={}\n", encode_hex(&score(0x11)))),
            "{stub}"
        );
        // A blob the store holds is its bytes, there as anywhere.
        assert_eq!(
            fs::read(gens.gen_path(1).join(format!("sw/{objtype}/bin/migctl"))).unwrap(),
            [0x33u8; 64]
        );

        // With the blob in the store, no allowance is asked.
        fs::write(store.join(encode_hex(&score(0x11))), [0x11u8; 64]).unwrap();
        gens.write_generation(&evaluated, false, 10).expect("every blob is in the store");
        assert_eq!(
            fs::read(gens.gen_path(2).join(format!("sw/{objtype}/bin/migd"))).unwrap(),
            [0x11u8; 64]
        );

        fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn source_trees_are_realized_into_every_generation_and_bound_for_both_arches() {
    for &(arch_name, pkg_arch) in ARCH_CASES {
        let root = temp_root(&format!("source-trees-{arch_name}"));
        let fixtures = source_fixtures(pkg_arch);
        let names = [
            "r9-fonts",
            "r9-nerd-fonts",
            "r9-wallpapers",
            "r9-man",
            "r9-src",
            "libstd-r9-src",
        ];
        let mut entries = base_entries(pkg_arch, "0.1.0", score(0x11), "1.0.0", score(0x22));
        for (record, bytes, _) in &fixtures {
            store_blob(&root, record, bytes);
            entries.push(record.clone());
        }
        write_index_entries(&root, pkg_arch, entries);
        store_binary_blobs(&root);
        let evaluated = evaluate_with_sources(arch_name, &names);
        let gens = GenerationRoot::new(&root);
        let compiled = gens.write_generation(&evaluated, false, 10).expect("source trees realize");
        assert_eq!(compiled.package_count, 16, "10 system/initrd + 6 source packages");
        assert_eq!(gens.info()[0].package_count, 16);

        let gen_dir = gens.gen_path(1);
        let lock = fs::read_to_string(gen_dir.join("pkgs.lock")).unwrap();
        let gc = fs::read_to_string(gen_dir.join("gc-roots.scores")).unwrap();
        let manifest = fs::read_to_string(gen_dir.join("pkg-manifest.txt")).unwrap();
        for (record, _, files) in &fixtures {
            let score_hex = record.score_hex();
            assert!(lock.contains(&format!("{} 0.0.0 {score_hex}", record.name)), "{lock}");
            assert!(gc.contains(&score_hex), "{gc}");
            assert!(
                manifest.contains(&format!(
                    "source\t{}\t0.0.0\t{score_hex}\t\t{score_hex}\n",
                    record.name
                )),
                "{manifest}"
            );
            for (path, bytes) in files {
                let realized = fs::read(gen_dir.join(path))
                    .unwrap_or_else(|e| panic!("{} missing for {arch_name}: {e}", path));
                assert_eq!(realized, *bytes, "{path} on {arch_name}");
            }
        }
        let namespace = fs::read_to_string(gen_dir.join("svc/namespace.extra")).unwrap();
        let expected = "\
bind /cfg/r9/generations/gen-0001/lib/font /lib/font
bind /cfg/r9/generations/gen-0001/lib/wallpaper /lib/wallpaper
bind /cfg/r9/generations/gen-0001/sys/man /sys/man
bind /cfg/r9/generations/gen-0001/sys/src/libstd_r9 /sys/src/libstd_r9
bind /cfg/r9/generations/gen-0001/sys/src/r9 /sys/src/r9
";
        assert_eq!(namespace, expected);
        for dir in [
            "lib/font",
            "lib/font/ttf",
            "lib/wallpaper",
            "sys/man",
            "sys/src/r9",
            "sys/src/libstd_r9",
        ] {
            assert!(root.join(dir).is_dir(), "bind mountpoint {dir} missing on {arch_name}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &str| {
                fs::metadata(gen_dir.join(path)).unwrap().permissions().mode() & 0o777
            };
            assert_eq!(mode("lib/font/bit"), 0o755);
            assert_eq!(mode("lib/font/bit/lucm/unicode.9.font"), 0o644);
            assert_eq!(mode("sys/src/r9/build.sh"), 0o755);
            assert_eq!(mode("sys/src/r9/r9-pkgstore/Cargo.toml"), 0o644);
        }
        fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn plan_package_bins_dedups_same_score_and_both_bin_normalizations() {
    use r9_pkgstore::{ResolvedGenerationPackages, ResolvedPackage};
    use r9_rebuild::generation::plan_package_bins;
    for &(arch_name, pkg_arch) in ARCH_CASES {
        let bind = ResolvedPackage {
            name: "bind".to_owned(),
            version: "0.1.0".to_owned(),
            arch: pkg_arch,
            venti_score: score(0x55),
            layer: "initrd".to_owned(),
            bins: vec!["/<objtype>/bin/bind".to_owned(), "/bin/bind".to_owned()],
            tree_root: String::new(),
        };
        let alias = ResolvedPackage {
            name: "bind-alias".to_owned(),
            version: "0.1.0".to_owned(),
            arch: pkg_arch,
            venti_score: score(0x55),
            layer: "system".to_owned(),
            bins: vec!["/<objtype>/bin/bind".to_owned()],
            tree_root: String::new(),
        };
        let packages = ResolvedGenerationPackages {
            arch: pkg_arch,
            initrd: vec![bind.clone()],
            system: vec![bind, alias],
            source: Vec::new(),
            pkg_manifest: String::new(),
            gc_roots: String::new(),
        };
        let planned = plan_package_bins(&packages).expect("same score is one write");
        assert_eq!(planned.len(), 1, "{arch_name}");
        assert_eq!(planned[0].rel_path, format!("{}/bin/bind", pkg_arch.as_str()));
        assert_eq!(planned[0].score_hex, encode_hex(&score(0x55)));
    }
}

#[test]
fn the_same_package_in_initrd_and_system_is_realized_once_for_both_arches() {
    for &(arch_name, pkg_arch) in ARCH_CASES {
        let objtype = pkg_arch.as_str();
        let root = temp_root(&format!("duplicate-bind-{arch_name}"));
        let bind = PkgRecord::new(
            "bind",
            "0.1.0",
            pkg_arch,
            score(0x55),
            "initrd",
            vec![
                "/<objtype>/bin/bind".to_owned(),
                "/bin/bind".to_owned(),
            ],
            "",
        );
        let mut entries = base_entries(pkg_arch, "0.1.0", score(0x11), "1.0.0", score(0x22));
        entries.push(bind.clone());
        write_index_entries(&root, pkg_arch, entries);
        store_binary_blobs(&root);
        let evaluated = evaluate_config(
            arch_name,
            &config_with_packages(&["boot", "bind"], &["migd", "bind"], &[]),
        );
        let gens = GenerationRoot::new(&root);
        let compiled = gens
            .write_generation(&evaluated, false, 10)
            .expect("duplicate initrd/system bins realize once");
        assert_eq!(compiled.package_count, 11, "10 base packages plus bind once");
        assert_eq!(gens.info()[0].package_count, 11);
        let gen_dir = gens.gen_path(1);
        assert_eq!(
            fs::read(gen_dir.join(format!("sw/{objtype}/bin/bind"))).unwrap(),
            [0x55u8; 64]
        );
        let lock = fs::read_to_string(gen_dir.join("pkgs.lock")).unwrap();
        assert_eq!(
            lock.lines().filter(|line| line.starts_with("bind 0.1.0 ")).count(),
            1,
            "{lock}"
        );
        assert_eq!(lock.lines().filter(|line| !line.trim().is_empty()).count(), 11);
        let manifest = fs::read_to_string(gen_dir.join("pkg-manifest.txt")).unwrap();
        assert_eq_occurrences(&manifest, "\tbind\t0.1.0\t", 2);
        let gc = fs::read_to_string(gen_dir.join("gc-roots.scores")).unwrap();
        assert_eq!(gc.lines().count(), 11, "{gc}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(gen_dir.join(format!("sw/{objtype}/bin/bind")))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o755);
        }
        fs::remove_dir_all(&root).unwrap();
    }
}

fn assert_eq_occurrences(text: &str, needle: &str, expected: usize) {
    let found = text.matches(needle).count();
    assert_eq!(found, expected, "expected {expected} occurrences of {needle:?} in:\n{text}");
}

#[test]
fn conflicting_packages_for_one_bin_path_fail_closed_for_both_arches() {
    for &(arch_name, pkg_arch) in ARCH_CASES {
        let objtype = pkg_arch.as_str();
        let root = temp_root(&format!("conflict-bin-{arch_name}"));
        let mut entries = base_entries(pkg_arch, "0.1.0", score(0x11), "1.0.0", score(0x22));
        let migctl = entries
            .iter_mut()
            .find(|entry| entry.name == "migctl")
            .expect("migctl base entry");
        migctl.bins = vec!["/bin/migd".to_owned()];
        write_index_entries(&root, pkg_arch, entries);
        store_binary_blobs(&root);
        let evaluated = evaluate_config(
            arch_name,
            &config_with_packages(&["boot"], &["migd", "migctl"], &[]),
        );
        let gens = GenerationRoot::new(&root);
        let error = match gens.write_generation(&evaluated, false, 10) {
            Ok(_) => panic!("conflicting bin claims must fail closed on {arch_name}"),
            Err(error) => error,
        };
        assert!(
            matches!(error, r9_rebuild::generation::GenerationError::PackageStore(_)),
            "{error:?}"
        );
        let text = error.to_string();
        assert!(text.contains(&format!("sw/{objtype}/bin/migd")), "path: {text}");
        assert!(text.contains("migd 0.1.0"), "first package: {text}");
        assert!(text.contains("migctl 0.1.0"), "second package: {text}");
        assert!(text.contains(&encode_hex(&score(0x11))), "first score: {text}");
        assert!(text.contains(&encode_hex(&score(0x33))), "second score: {text}");
        assert!(gens.list().is_empty(), "conflicting generation is not committed");
        fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn a_nested_source_tree_binds_its_own_root_and_score_change_rolls_back() {
    for &(arch_name, pkg_arch) in ARCH_CASES {
        let root = temp_root(&format!("nested-source-{arch_name}"));
        let (record, bytes) = source_record(
            pkg_arch,
            "r9-nerd-fonts",
            vec![TreeEntry::file("tiny-fallback.ttf", 0o644, b"v1".to_vec())],
        );
        let mut entries = base_entries(pkg_arch, "0.1.0", score(0x11), "1.0.0", score(0x22));
        entries.push(record.clone());
        write_index_entries(&root, pkg_arch, entries.clone());
        store_binary_blobs(&root);
        store_blob(&root, &record, &bytes);
        let evaluated = evaluate_with_sources(arch_name, &["r9-nerd-fonts"]);
        let gens = GenerationRoot::new(&root);
        let compiled = gens.write_generation(&evaluated, false, 10).expect("gen1");
        assert_eq!(compiled.package_count, 11);
        let gen1 = gens.gen_path(1);
        assert_eq!(
            fs::read(gen1.join("lib/font/ttf/tiny-fallback.ttf")).unwrap(),
            b"v1"
        );
        assert_eq!(
            fs::read_to_string(gen1.join("svc/namespace.extra")).unwrap(),
            "bind /cfg/r9/generations/gen-0001/lib/font/ttf /lib/font/ttf\n"
        );
        assert!(root.join("lib/font/ttf").is_dir());

        let (record2, bytes2) = source_record(
            pkg_arch,
            "r9-nerd-fonts",
            vec![TreeEntry::file("tiny-fallback.ttf", 0o644, b"v2".to_vec())],
        );
        let mut entries2 = base_entries(pkg_arch, "0.1.0", score(0x11), "1.0.0", score(0x22));
        entries2.push(record2.clone());
        write_index_entries(&root, pkg_arch, entries2);
        store_blob(&root, &record2, &bytes2);
        gens.write_generation(&evaluated, false, 10).expect("gen2");
        assert_eq!(
            fs::read(gens.gen_path(2).join("lib/font/ttf/tiny-fallback.ttf")).unwrap(),
            b"v2"
        );
        gens.write_current(1).unwrap();
        assert_eq!(
            fs::read(gens.gen_path(1).join("lib/font/ttf/tiny-fallback.ttf")).unwrap(),
            b"v1"
        );
        fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn a_missing_source_tree_blob_is_an_error_naming_score_package_and_path() {
    for &(arch_name, pkg_arch) in ARCH_CASES {
        let root = temp_root(&format!("missing-source-{arch_name}"));
        let (record, bytes) = source_record(
            pkg_arch,
            "r9-fonts",
            vec![
                TreeEntry::dir("bit", 0o755),
                TreeEntry::file("bit/MAP", 0o644, b"map".to_vec()),
            ],
        );
        let mut entries = base_entries(pkg_arch, "0.1.0", score(0x11), "1.0.0", score(0x22));
        entries.push(record.clone());
        write_index_entries(&root, pkg_arch, entries);
        store_binary_blobs(&root);
        let evaluated = evaluate_with_sources(arch_name, &["r9-fonts"]);
        let gens = GenerationRoot::new(&root);
        let error = gens.write_generation(&evaluated, false, 10).unwrap_err();
        let text = error.to_string();
        assert!(text.contains(&record.score_hex()), "the score: {text}");
        assert!(text.contains("r9-fonts 0.0.0"), "the package: {text}");
        assert!(text.contains("/lib/font"), "the guest path: {text}");
        assert!(gens.list().is_empty(), "nothing is staged: {:?}", gens.list());

        let store_path = root.join("cfg/r9/pkgs-store").join(record.score_hex());
        fs::write(&store_path, b"not-a-tree").unwrap();
        let error = gens.write_generation(&evaluated, false, 10).unwrap_err();
        let text = error.to_string();
        assert!(text.contains(&record.score_hex()), "corrupt score: {text}");
        assert!(text.contains("r9-fonts"), "corrupt package: {text}");
        assert!(gens.list().is_empty(), "corrupt tree is not staged");
        fs::remove_file(&store_path).unwrap();

        let stubs = GenerationRoot::new(&root).with_stub_blobs();
        stubs.write_generation(&evaluated, false, 10).expect("staged with placeholders");
        let placeholder =
            fs::read_to_string(gens.gen_path(1).join("lib/font/R9PKGTREESTUB01")).unwrap();
        assert!(placeholder.contains("R9PKGTREESTUB01"), "{placeholder}");
        assert!(placeholder.contains(&record.score_hex()), "{placeholder}");
        assert!(placeholder.contains("r9-fonts"), "{placeholder}");
        assert!(placeholder.contains("/lib/font"), "{placeholder}");

        fs::write(&store_path, &bytes).unwrap();
        gens.write_generation(&evaluated, false, 10).expect("real tree after stub");
        assert_eq!(
            fs::read(gens.gen_path(2).join("lib/font/bit/MAP")).unwrap(),
            b"map"
        );
        fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn cli_build_install_and_switch_realize_source_trees_for_both_arches() {
    for &(arch_name, pkg_arch) in ARCH_CASES {
        let root = temp_root(&format!("cli-source-{arch_name}"));
        let (record, bytes) = source_record(
            pkg_arch,
            "r9-fonts",
            vec![TreeEntry::file("bit/MAP", 0o644, b"map".to_vec())],
        );
        let mut entries = base_entries(pkg_arch, "0.1.0", score(0x11), "1.0.0", score(0x22));
        entries.push(record.clone());
        write_index_entries(&root, pkg_arch, entries);
        store_binary_blobs(&root);
        store_blob(&root, &record, &bytes);
        let config_path = root.join("configuration.nix");
        fs::write(&config_path, config_with_sources(&["r9-fonts"])).unwrap();
        let root_flag = root.to_string_lossy().into_owned();
        let config_flag = config_path.to_string_lossy().into_owned();
        let base = |command: &str, extra: &[&str]| {
            let mut args = vec![
                command.to_owned(),
                "--config".to_owned(),
                config_flag.clone(),
                "--root".to_owned(),
                root_flag.clone(),
                "--arch".to_owned(),
                arch_name.to_owned(),
            ];
            args.extend(extra.iter().map(|value| (*value).to_owned()));
            run_cli(&args)
        };
        let built = base("build", &[]).unwrap();
        assert!(built[0].starts_with("Staged gen-0001"), "{built:?}");
        assert_eq!(fs::read(root.join("cfg/r9/generations/gen-0001/lib/font/bit/MAP")).unwrap(), b"map");
        let installed = base("install", &["--yes"]).unwrap();
        assert!(installed[0].starts_with("Installed gen-0002"), "{installed:?}");
        assert_eq!(fs::read(root.join("cfg/r9/generations/gen-0002/lib/font/bit/MAP")).unwrap(), b"map");
        let switched = base("switch", &[]).unwrap();
        assert!(switched[0].starts_with("OK gen=gen-0003"), "{switched:?}");
        assert_eq!(fs::read(root.join("cfg/r9/generations/gen-0003/lib/font/bit/MAP")).unwrap(), b"map");
        assert!(
            fs::read_to_string(root.join("cfg/r9/generations/gen-0003/svc/namespace.extra"))
                .unwrap()
                .contains("bind /cfg/r9/generations/gen-0003/lib/font /lib/font")
        );
        fs::remove_dir_all(&root).unwrap();
    }
}

/// The allowance is a flag, for the host tests' command lines: nothing on a
/// system passes it.
#[test]
fn the_allowance_is_a_flag_on_the_commands_that_write_a_generation() {
    for &(arch_name, pkg_arch) in ARCH_CASES {
        let root = temp_root(&format!("flag-{arch_name}"));
        write_index(&root, pkg_arch, "0.1.0", score(0x11), "1.0.0", score(0x22));
        let config_path = root.join("configuration.nix");
        fs::write(&config_path, config()).unwrap();
        let build = |extra: &[&str]| {
            let mut argv = vec![
                "build".to_owned(),
                "--config".to_owned(),
                config_path.to_string_lossy().into_owned(),
                "--root".to_owned(),
                root.to_string_lossy().into_owned(),
                "--arch".to_owned(),
                arch_name.to_owned(),
            ];
            argv.extend(extra.iter().map(|word| (*word).to_owned()));
            run_cli(&argv)
        };
        // This root has no store at all: the first package the tree realizes, the
        // initrd's, is the one named.
        let error = build(&[]).unwrap_err();
        assert!(error.contains(&encode_hex(&score(0x22))), "{error}");
        assert!(error.contains("boot 1.0.0"), "{error}");
        let staged = build(&["--allow-stub-blobs"]).unwrap();
        assert!(staged[0].starts_with("Staged gen-0001 digest="), "{staged:?}");

        // Not a flag of a command that writes nothing.
        let error =
            run_cli(&["generations".to_owned(), "--allow-stub-blobs".to_owned()]).unwrap_err();
        assert!(error.contains("'generations' takes no --allow-stub-blobs"), "{error}");
        fs::remove_dir_all(&root).unwrap();
    }
}
