use r9_nixcfg::MemoryLoader;
use r9_nixcfg::evaluate_node_config;
use r9_pkgstore::{
    PkgArch, PkgIndex, PkgRecord, PkgStoreError, SourceTree, TreeEntry, blake3_hex, decode_hex32,
    encode_hex, public_key_from_seed, resolve_generation_packages, source_tree_guest_path,
};

const SEED: [u8; 32] = [7u8; 32];

fn score(tag: u8) -> [u8; 32] {
    [tag; 32]
}

fn sample_index(arch: PkgArch) -> PkgIndex {
    let entries = vec![
        PkgRecord::new(
            "migd",
            "0.1.0",
            arch,
            score(0x11),
            "system",
            vec!["/<objtype>/bin/migd".to_owned()],
            "",
        ),
        PkgRecord::new(
            "boot",
            "1.0.0",
            arch,
            score(0x22),
            "initrd",
            vec!["/<objtype>/bin/boot".to_owned()],
            "",
        ),
        PkgRecord::new(
            "r9-git",
            "0.1.0",
            arch,
            score(0x33),
            "system",
            vec!["/<objtype>/bin/r9-git".to_owned(), "/bin/git".to_owned()],
            "",
        ),
        PkgRecord::new(
            "beacon",
            "0.1.0",
            arch,
            score(0x44),
            "system",
            vec!["/<objtype>/bin/beacon".to_owned()],
            "",
        ),
        PkgRecord::new(
            "cpusrv",
            "0.1.0",
            arch,
            score(0x55),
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
            score(0x66),
            "system",
            vec!["/<objtype>/bin/exportfs".to_owned()],
            "",
        ),
        PkgRecord::new(
            "discover",
            "0.1.0",
            arch,
            score(0x77),
            "system",
            vec!["/<objtype>/bin/discover".to_owned()],
            "",
        ),
        PkgRecord::new(
            "domd",
            "0.1.0",
            arch,
            score(0x88),
            "system",
            vec!["/<objtype>/bin/domd".to_owned()],
            "",
        ),
    ];
    PkgIndex::new(arch, 1_700_000_000, entries)
        .expect("index")
        .signed(&SEED)
        .expect("signed")
}

fn spec(arch: &str, pkg_index: Option<&str>) -> r9_nixcfg::schema::NodeSpec {
    let pkg_line = pkg_index
        .map(|path| format!("system.pkgIndex = \"{path}\";"))
        .unwrap_or_default();
    let config = format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "pkg01"; domain = "acme.r9"; }};
          mesh.authority = {{
            enable = true;
            mode = "standalone";
            rootCaPub = "{pubkey}";
          }};
          boot.initrd.packages = [ "boot" ];
          environment.systemPackages = [ "migd" ];
          services.cpu.enable = true;
          services.cpu.migration.enable = false;
          system.stateVersion = "2026.12";
          {pkg_line}
        }}
        "#,
        pubkey = encode_hex(&public_key_from_seed(&SEED)),
    );
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/configuration.nix", config);
    evaluate_node_config(&loader, "/cfg/r9/configuration.nix", arch)
        .expect("valid config")
        .spec
}

#[test]
fn encode_parse_and_verify_round_trip() {
    for arch in [PkgArch::Amd64, PkgArch::Arm64] {
        let index = sample_index(arch);
        let text = index.encode().expect("encode");
        assert!(text.starts_with(&format!(
            "R9PKG01\narch={}\ncreated_unix=1700000000\n",
            arch.as_str()
        )));
        assert!(text.lines().next_back().unwrap().starts_with("sig="));
        let parsed = PkgIndex::parse_and_verify(&text, &public_key_from_seed(&SEED))
            .expect("parse and verify");
        assert_eq!(parsed, index);
        assert_eq!(parsed.find("migd").unwrap().version, "0.1.0");
        assert_eq!(parsed.find("migd").unwrap().arch, arch);
    }
}

#[test]
fn tampering_bad_magic_arch_score_duplicates_and_signature_fail_closed() {
    let index = sample_index(PkgArch::Amd64);
    let text = index.encode().unwrap();
    let pubkey = public_key_from_seed(&SEED);

    let bad_magic = text.replacen("R9PKG01", "R9PKG02", 1);
    assert!(matches!(
        PkgIndex::parse_and_verify(&bad_magic, &pubkey),
        Err(PkgStoreError::BadMagic(_))
    ));

    let bad_arch = text.replacen("arch=amd64", "arch=mips", 1);
    assert!(matches!(
        PkgIndex::parse_and_verify(&bad_arch, &pubkey),
        Err(PkgStoreError::UnknownArch(_))
    ));

    let bad_score = text.replacen(&"11".repeat(32), &"zz".repeat(32), 1);
    assert!(matches!(
        PkgIndex::parse_and_verify(&bad_score, &pubkey),
        Err(PkgStoreError::InvalidScore(_))
    ));

    let short_score = text.replacen(&"11".repeat(32), "abcd", 1);
    assert!(matches!(
        PkgIndex::parse_and_verify(&short_score, &pubkey),
        Err(PkgStoreError::InvalidScore(_))
    ));

    let dup = PkgIndex::parse_unverified(&text).unwrap();
    let mut duplicate = dup.clone();
    duplicate.entries.push(duplicate.entries[0].clone());
    assert!(matches!(
        PkgIndex::new(PkgArch::Amd64, 0, duplicate.entries),
        Err(PkgStoreError::DuplicatePackage(_))
    ));

    let mut tampered = text.clone();
    let last = tampered.pop().unwrap();
    let replacement = if last == '0' { '1' } else { '0' };
    tampered.push(replacement);
    assert!(matches!(
        PkgIndex::parse_and_verify(&tampered, &pubkey),
        Err(PkgStoreError::InvalidSignature)
    ));

    let wrong_key = public_key_from_seed(&[9u8; 32]);
    assert!(matches!(
        PkgIndex::parse_and_verify(&text, &wrong_key),
        Err(PkgStoreError::InvalidSignature)
    ));
}

#[test]
fn resolution_is_deterministic_and_emits_lock_manifest_and_gc_roots() {
    for (arch_name, pkg_arch) in [("x86_64", PkgArch::Amd64), ("aarch64", PkgArch::Arm64)] {
        let index = sample_index(pkg_arch);
        let node = spec(arch_name, Some("/cfg/r9/pkgs.idx"));
        let first = resolve_generation_packages(&node, &index).expect("resolve");
        let second = resolve_generation_packages(&node, &index).expect("resolve again");
        assert_eq!(first, second);
        assert_eq!(first.package_count(), 8);
        assert_eq!(first.initrd.len(), 1);
        assert_eq!(first.initrd[0].name, "boot");
        assert!(first.system.iter().any(|pkg| pkg.name == "migd"));
        assert!(first.system.iter().any(|pkg| pkg.name == "r9-git"));
        assert!(first.system.iter().any(|pkg| pkg.name == "cpusrv"));
        assert!(first.system.iter().any(|pkg| pkg.name == "exportfs"));
        assert!(first.system.iter().any(|pkg| pkg.name == "beacon"));
        assert!(first.system.iter().any(|pkg| pkg.name == "discover"));
        assert!(first.system.iter().any(|pkg| pkg.name == "domd"));
        assert!(first.pkgs_lock_text().contains(&format!(
            "migd 0.1.0 {}",
            encode_hex(&score(0x11))
        )));
        assert!(first.gc_roots.contains(&encode_hex(&score(0x11))));
        assert!(first.gc_roots.contains(&encode_hex(&score(0x22))));
        assert!(first.gc_roots.contains(&encode_hex(&score(0x33))));
        assert_eq!(first.gc_roots.lines().count(), 8);
        assert!(first.pkg_manifest.contains(&format!("arch={}", pkg_arch.as_str())));
        assert_eq!(
            first.find_for_binary("migd", "/bin/migd").map(|pkg| pkg.name.as_str()),
            Some("migd")
        );
        assert_eq!(first.initrd_digest().len(), 64);
    }
}

#[test]
fn resolution_rejects_missing_packages_and_arch_mismatch() {
    let index = sample_index(PkgArch::Amd64);
    let node = spec("x86_64", Some("/cfg/r9/pkgs.idx"));
    let mut broken = node.clone();
    broken.environment.system_packages.push("missing-pkg".to_owned());
    assert!(matches!(
        resolve_generation_packages(&broken, &index),
        Err(PkgStoreError::MissingPackage { .. })
    ));

    let arm = PkgIndex::new(PkgArch::Arm64, 1, Vec::new()).unwrap();
    assert!(matches!(
        resolve_generation_packages(&node, &arm),
        Err(PkgStoreError::ArchMismatch { .. })
    ));

    let a64_node = spec("aarch64", Some("/cfg/r9/pkgs.idx"));
    assert!(matches!(
        resolve_generation_packages(&a64_node, &index),
        Err(PkgStoreError::ArchMismatch { .. })
    ));
}

#[test]
fn hex_helpers_are_strict() {
    let bytes = decode_hex32(&encode_hex(&[0xabu8; 32])).unwrap();
    assert_eq!(bytes, [0xabu8; 32]);
    assert!(decode_hex32("not-hex").is_err());
}

#[test]
fn source_tree_archive_is_canonical_deterministic_and_rejects_bad_trees() {
    let entries = vec![
        TreeEntry::file("font/bit/MAP", 0o644, b"map-bytes".to_vec()),
        TreeEntry::dir("font", 0o755),
        TreeEntry::dir("font/bit", 0o755),
        TreeEntry::file("font/bit/exec", 0o755, b"#!/bin/sh\n".to_vec()),
    ];
    let tree = SourceTree::new(entries.clone()).expect("valid tree");
    let encoded = tree.encode();
    assert!(encoded.starts_with(b"R9TREE01\n"));
    assert_eq!(
        tree.entries().iter().map(|entry| entry.path.as_str()).collect::<Vec<_>>(),
        vec!["font", "font/bit", "font/bit/MAP", "font/bit/exec"]
    );
    assert_eq!(tree.root_hex(), blake3_hex(&encoded));
    let parsed = SourceTree::parse(&encoded).expect("round-trip");
    assert_eq!(parsed, tree);
    assert_eq!(parsed.encode(), encoded);

    let reversed = entries.into_iter().rev().collect();
    let same = SourceTree::new(reversed).expect("sorted deterministically");
    assert_eq!(same.encode(), encoded);
    assert_eq!(same.root_hex(), tree.root_hex());

    let empty = SourceTree::empty();
    assert_eq!(empty.encode(), b"R9TREE01\n".to_vec());
    assert_eq!(SourceTree::parse(b"R9TREE01\n").unwrap(), empty);

    assert!(matches!(
        SourceTree::parse(b"R9TREE02\n"),
        Err(PkgStoreError::InvalidTreeArchive(_))
    ));
    assert!(matches!(
        SourceTree::parse(b"R9TREE01\nD\t0755\t../escape\n"),
        Err(PkgStoreError::InvalidTreeArchive(_))
    ));
    assert!(matches!(
        SourceTree::parse(b"R9TREE01\nF\t0644\t1\t/abs\nx"),
        Err(PkgStoreError::InvalidTreeArchive(_))
    ));
    assert!(matches!(
        SourceTree::parse(b"R9TREE01\nF\t0644\t1\ta\nx\nF\t0644\t1\ta\ny"),
        Err(PkgStoreError::InvalidTreeArchive(_))
    ));
    assert!(matches!(
        SourceTree::parse(b"R9TREE01\nF\t0644\t5\ta\nxy"),
        Err(PkgStoreError::InvalidTreeArchive(_))
    ));
    assert!(matches!(
        SourceTree::parse(b"R9TREE01\nD\t0755\tb\nD\t0755\ta\n"),
        Err(PkgStoreError::InvalidTreeArchive(_))
    ));
    assert!(matches!(
        SourceTree::parse(b"R9TREE01\nF\t0644\t1\ta\nxF\t0644\t1\ta/b\ny"),
        Err(PkgStoreError::InvalidTreeArchive(_))
    ));
    assert!(matches!(
        SourceTree::parse(b"R9TREE01\nF\t1000\t1\ta\nx"),
        Err(PkgStoreError::InvalidTreeArchive(_))
    ));
    assert!(matches!(
        SourceTree::new(vec![
            TreeEntry::file("a", 0o644, b"x".to_vec()),
            TreeEntry::file("a/b", 0o644, b"y".to_vec()),
        ]),
        Err(PkgStoreError::InvalidTreeArchive(_))
    ));
}

#[test]
fn source_tree_mounts_cover_every_source_package() {
    for record in r9_pkgstore::catalog()
        .iter()
        .filter(|record| record.allowed_layers.contains(&"source"))
    {
        let path = source_tree_guest_path(record.name)
            .unwrap_or_else(|| panic!("no guest path for {}", record.name));
        assert!(path.starts_with('/'), "{path}");
    }
    assert_eq!(source_tree_guest_path("r9-fonts"), Some("/lib/font"));
    assert_eq!(source_tree_guest_path("r9-nerd-fonts"), Some("/lib/font/ttf"));
    assert_eq!(source_tree_guest_path("r9-wallpapers"), Some("/lib/wallpaper"));
    assert_eq!(source_tree_guest_path("r9-src"), Some("/sys/src/r9"));
    assert_eq!(source_tree_guest_path("libstd-r9-src"), Some("/sys/src/libstd_r9"));
    assert_eq!(source_tree_guest_path("r9-man"), Some("/sys/man"));
    assert_eq!(source_tree_guest_path("migd"), None);
}

#[test]
fn source_tree_resolution_pins_score_tree_root_manifest_and_gc_roots() {
    for (arch_name, pkg_arch) in [("x86_64", PkgArch::Amd64), ("aarch64", PkgArch::Arm64)] {
        let tree = SourceTree::new(vec![
            TreeEntry::dir("bit", 0o755),
            TreeEntry::file("bit/MAP", 0o644, b"map".to_vec()),
        ])
        .unwrap();
        let bytes = tree.encode();
        let tree_score = decode_hex32(&blake3_hex(&bytes)).unwrap();
        let record = PkgRecord::new(
            "r9-fonts",
            "0.0.0",
            pkg_arch,
            tree_score,
            "source",
            Vec::new(),
            blake3_hex(&bytes),
        );
        let boot = PkgRecord::new(
            "boot",
            "1.0.0",
            pkg_arch,
            score(0x22),
            "initrd",
            vec!["/<objtype>/bin/boot".to_owned()],
            "",
        );
        let mut entries = vec![record, boot];
        for (name, tag) in [
            ("beacon", 0x44u8),
            ("discover", 0x77),
            ("domd", 0x88),
            ("exportfs", 0x66),
        ] {
            entries.push(PkgRecord::new(
                name,
                "0.1.0",
                pkg_arch,
                score(tag),
                "system",
                vec![format!("/<objtype>/bin/{name}")],
                "",
            ));
        }
        let index = PkgIndex::new(pkg_arch, 1, entries)
            .expect("source index")
            .signed(&SEED)
            .unwrap();
        let mut loader = MemoryLoader::new();
        loader.insert(
            "/cfg/r9/configuration.nix",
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
                  boot.initrd.packages = [ "boot" ];
                  environment.systemPackages = [ ];
                  environment.sourceTrees = [ "r9-fonts" ];
                  programs.git.enable = false;
                  services.cpu.migration.enable = false;
                  system.stateVersion = "2026.12";
                }}
                "#,
                encode_hex(&public_key_from_seed(&SEED))
            ),
        );
        let spec = evaluate_node_config(&loader, "/cfg/r9/configuration.nix", arch_name)
            .expect("config")
            .spec;
        let resolved = resolve_generation_packages(&spec, &index).expect("resolve source");
        assert_eq!(resolved.source.len(), 1);
        assert_eq!(resolved.package_count(), 6);
        assert_eq!(resolved.source[0].tree_root, blake3_hex(&bytes));
        assert!(resolved.pkg_manifest.contains(&format!(
            "source\tr9-fonts\t0.0.0\t{}\t\t{}\n",
            blake3_hex(&bytes),
            blake3_hex(&bytes)
        )));
        assert!(resolved.gc_roots.contains(&blake3_hex(&bytes)));
        assert!(resolved.pkgs_lock_text().contains(&format!(
            "r9-fonts 0.0.0 {}",
            blake3_hex(&bytes)
        )));
    }
}

#[test]
fn source_packages_require_a_real_tree_root_matching_the_blob() {
    for arch in [PkgArch::Amd64, PkgArch::Arm64] {
        let record = PkgRecord::new(
            "r9-fonts",
            "0.0.0",
            arch,
            score(0x55),
            "source",
            Vec::new(),
            "",
        );
        assert!(matches!(
            PkgIndex::new(arch, 1, vec![record]),
            Err(PkgStoreError::InvalidTreeRoot(_))
        ));

        let record = PkgRecord::new(
            "r9-fonts",
            "0.0.0",
            arch,
            score(0x55),
            "source",
            Vec::new(),
            encode_hex(&score(0x66)),
        );
        assert!(matches!(
            PkgIndex::new(arch, 1, vec![record]),
            Err(PkgStoreError::InvalidEntry(_))
        ));

        let record = PkgRecord::new(
            "r9-fonts",
            "0.0.0",
            arch,
            score(0x55),
            "source",
            vec!["/lib/font".to_owned()],
            encode_hex(&score(0x55)),
        );
        assert!(matches!(
            PkgIndex::new(arch, 1, vec![record]),
            Err(PkgStoreError::InvalidEntry(_))
        ));

        let record = PkgRecord::new(
            "r9-fonts",
            "0.0.0",
            arch,
            score(0x55),
            "source",
            Vec::new(),
            encode_hex(&score(0x55)),
        );
        let index = PkgIndex::new(arch, 1, vec![record])
            .expect("valid source record")
            .signed(&SEED)
            .unwrap();
        let parsed =
            PkgIndex::parse_and_verify(&index.encode().unwrap(), &public_key_from_seed(&SEED))
                .expect("round-trip source record");
        let source = parsed.find("r9-fonts").unwrap();
        assert_eq!(source.tree_root, encode_hex(&score(0x55)));
        assert_eq!(source.venti_score, score(0x55));
    }
}

#[test]
fn riscv64_architecture_name_round_trips_in_pkgstore() {
    assert_eq!(PkgArch::parse("riscv64"), Some(PkgArch::Riscv64));
    assert_eq!(PkgArch::Riscv64.as_str(), "riscv64");
    assert_eq!(PkgArch::from_node_arch(r9_nixcfg::schema::Arch::Riscv64), PkgArch::Riscv64);
    let index = sample_index(PkgArch::Riscv64);
    let text = index.encode().expect("encode riscv64 index");
    assert!(text.starts_with("R9PKG01\narch=riscv64\n"));
    let parsed = PkgIndex::parse_and_verify(&text, &public_key_from_seed(&SEED))
        .expect("verify riscv64 index");
    assert_eq!(parsed, index);
}
