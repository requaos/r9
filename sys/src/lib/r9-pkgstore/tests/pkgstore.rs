use r9_nixcfg::MemoryLoader;
use r9_nixcfg::evaluate_node_config;
use r9_pkgstore::{
    PkgArch, PkgIndex, PkgRecord, PkgStoreError, decode_hex32, encode_hex,
    public_key_from_seed, resolve_generation_packages,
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
        assert_eq!(first.package_count(), 6);
        assert_eq!(first.initrd.len(), 1);
        assert_eq!(first.initrd[0].name, "boot");
        assert!(first.system.iter().any(|pkg| pkg.name == "migd"));
        assert!(first.system.iter().any(|pkg| pkg.name == "r9-git"));
        assert!(first.system.iter().any(|pkg| pkg.name == "cpusrv"));
        assert!(first.system.iter().any(|pkg| pkg.name == "exportfs"));
        assert!(first.system.iter().any(|pkg| pkg.name == "beacon"));
        assert!(first.pkgs_lock_text().contains(&format!(
            "migd 0.1.0 {}",
            encode_hex(&score(0x11))
        )));
        assert!(first.gc_roots.contains(&encode_hex(&score(0x11))));
        assert!(first.gc_roots.contains(&encode_hex(&score(0x22))));
        assert!(first.gc_roots.contains(&encode_hex(&score(0x33))));
        assert_eq!(first.gc_roots.lines().count(), 6);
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
