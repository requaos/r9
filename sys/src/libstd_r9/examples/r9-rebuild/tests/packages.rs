use std::fs;
use std::path::{Path, PathBuf};

use r9_nixcfg::{MemoryLoader, evaluate_node_config};
use r9_pkgstore::{
    PkgArch, PkgIndex, PkgRecord, blake3_hex, encode_hex, public_key_from_seed,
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

fn config() -> String {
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
          environment.systemPackages = [ "migd" ];
          services.cpu.enable = true;
          services.venti = {{
            enable = true;
            arenas = [ "/dev/sd0/arenas" ];
            index = [ "/dev/sd0/isect" ];
          }};
          system.pkgIndex = "/cfg/r9/pkgs.idx";
          system.stateVersion = "2026.12";
        }}
        "#,
        encode_hex(&public_key_from_seed(&SEED))
    )
}

fn evaluate(arch: &str) -> r9_nixcfg::EvaluatedGeneration {
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/configuration.nix", config());
    evaluate_node_config(&loader, "/cfg/r9/configuration.nix", arch).expect("config")
}

fn write_index(
    root: &Path,
    arch: PkgArch,
    migd_version: &str,
    migd_score: [u8; 32],
    boot_version: &str,
    boot_score: [u8; 32],
) {
    let entries = vec![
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
    ];
    let index = PkgIndex::new(arch, 1_700_000_000, entries)
        .unwrap()
        .signed(&SEED)
        .unwrap();
    let path = root.join("cfg/r9/pkgs.idx");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, index.encode().unwrap()).unwrap();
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
                && line.contains("packages=8")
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
        assert_eq!(compiled.package_count, 8);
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
        for tag in [0x22u8, 0x33, 0x66, 0x77, 0x88, 0x99, 0xaa] {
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
