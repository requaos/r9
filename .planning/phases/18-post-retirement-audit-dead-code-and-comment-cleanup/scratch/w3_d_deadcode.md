# Dead Code & Retire Hitlist for W3_D (108 hits)

| File:Line | Match | Snippet |
|---|---|---|
| `tools/retire-check/tests/fixtures.rs:84` | `harvey` | `source = "harvey"` |
| `tools/retire-check/tests/fixtures.rs:186` | `todo` | `"//! devip\n#![forbid(unsafe_code)]\npub fn attach(_spec: &[u8]) -> Result<Chan> { todo!() }\n",` |
| `tools/retire-check/tests/fixtures.rs:232` | `harvey` | `"\n[[file]]\npath = \"/amd64/lib/libap.a\"\nsource = \"harvey\"\n\` |
| `tools/retire-check/tests/fixtures.rs:263` | `harvey` | `"\n[[file]]\npath = \"/amd64/bin/cat\"\nsource = \"harvey\"\n\` |
| `tools/retire-check/tests/fixtures.rs:282` | `harvey` | `"\n[[file]]\npath = \"/amd64/bin/ramfs\"\nsource = \"harvey\"\n\` |
| `tools/retire-check/tests/fixtures.rs:297` | `harvey` | `source = \"harvey\"\nin_image = false\n",` |
| `tools/retire-check/tests/fixtures.rs:310` | `harvey` | `repo.write("flake.nix", "{\n  inputs.harvey.url = \"github:requaos/harvey\";\n}\n");` |
| `tools/retire-check/tests/fixtures.rs:315` | `harvey` | `assert!(message.contains("inputs.harvey"), "{message}");` |
| `tools/retire-check/tests/fixtures.rs:370` | `harvey` | `"\n[[file]]\npath = \"/amd64/bin/h{compiler}\"\nsource = \"harvey\"\n\` |
| `tools/retire-check/tests/fixtures.rs:375` | `retired` | `repo.write("README.md", "# r9\n\nHarvey is retired and archived read-only.\n");` |
| `tools/retire-check/tests/fixtures.rs:385` | `harvey` | `repo.write("vendor/harvey/README.md", "legacy tree\n");` |
| `tools/retire-check/tests/fixtures.rs:389` | `harvey` | `assert!(message.contains("vendor/harvey"), "{message}");` |
| `tools/retire-check/tests/fixtures.rs:396` | `retired` | `repo.write("README.md", "# r9\n\nHarvey is retired; its repository is archived read-only.\n");` |
| `tools/retire-check/src/gates.rs:18` | `harvey` | `const MARKERS: [&str; 4] = ["R9_HARVEY_DIR", "HARVEY_SRC", "inputs.harvey", "R9_MKPAQFS"];` |
| `tools/retire-check/src/manifests.rs:219` | `harvey` | `let source_value = section.field("source").unwrap_or("harvey").to_string();` |
| `tools/retire-check/src/manifests.rs:244` | `harvey` | `let source_value = section.field("source").unwrap_or("harvey").to_string();` |
| `tools/retire-check/src/manifests.rs:265` | `harvey` | `source: section.field("source").unwrap_or("harvey").to_string(),` |
| `tools/retire-check/src/manifests.rs:292` | `harvey` | `if is_binary_file("harvey", &staged_path, &from, Some(mode)) {` |
| `tools/retire-check/src/manifests.rs:293` | `harvey` | `let class = classify("harvey", &staged_path, &from);` |
| `tools/retire-check/src/manifests.rs:299` | `harvey` | `source: "harvey".to_string(),` |
| `tools/retire-check/src/manifests.rs:390` | `harvey` | `"harvey" => {` |
| `tools/retire-check/src/manifests.rs:479` | `harvey` | `if source != "harvey" {` |
| `tools/retire-check/src/toolchain.rs:6` | `harvey` | `//! `vendor/harvey/` is absent, because the requirement begins "with the` |
| `tools/retire-check/src/toolchain.rs:20` | `harvey` | `const RETIRE_05_TITLE: &str = "vendor/harvey is removed and the README carries the banner";` |
| `tools/retire-check/src/toolchain.rs:54` | `harvey` | `let harvey = root.join("vendor/harvey");` |
| `tools/retire-check/src/toolchain.rs:168` | `harvey` | `let harvey_absent = !harvey.exists();` |
| `tools/retire-check/src/toolchain.rs:171` | `harvey` | `Finding::error("vendor/harvey still exists; RETIRE-03 requires it absent")` |
| `tools/retire-check/src/toolchain.rs:172` | `harvey` | `.at("vendor/harvey", None),` |
| `tools/retire-check/src/toolchain.rs:182` | `harvey` | `.detail(format!("vendor/harvey: {}", if harvey_absent { "absent" } else { "present" }));` |
| `tools/retire-check/src/toolchain.rs:211` | `harvey` | `let harvey = root.join("vendor/harvey");` |
| `tools/retire-check/src/toolchain.rs:214` | `harvey` | `let harvey_absent = !harvey.exists();` |
| `tools/retire-check/src/toolchain.rs:216` | `harvey` | `report = report.detail("vendor/harvey: absent");` |
| `tools/retire-check/src/toolchain.rs:219` | `harvey` | `report.finding(Finding::error("vendor/harvey still exists").at("vendor/harvey", None));` |
| `tools/retire-check/src/toolchain.rs:247` | `HARVEY` | `let archive_marker = root.join("HARVEY-ARCHIVED");` |
| `tools/retire-check/src/toolchain.rs:250` | `HARVEY` | `report = report.detail("HARVEY-ARCHIVED marker: present");` |
| `tools/retire-check/src/toolchain.rs:267` | `harvey` | `"vendor/harvey {}, README banner {}, archive record {}",` |
| `tools/retire-check/src/toolchain.rs:318` | `harvey` | `if !lower.contains("harvey") {` |
| `tools/retire-check/src/toolchain.rs:322` | `retired` | `["retired", "retirement", "archived", "archive", "deprecated", "deprecation", "no longer"];` |
| `tools/mig-verify/tests/m8_security_and_rollback.rs:9` | `retired` | `//!   retired, losing no page.` |
| `tools/mig-verify/tests/m8_security_and_rollback.rs:263` | `retired` | `// A focused pager pin: generation 0 is drained and retired, generation 1` |
| `tools/mig-verify/src/microvm.rs:488` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `tools/mig-verify/src/microvm.rs:498` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `tools/mig-verify/src/microvm.rs:503` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `xtask/tests/threat_model.rs:231` | `retired` | `"bits 18-20 were retired with software cryptographic memory",` |
| `xtask/tests/threat_model.rs:238` | `retired` | `// Stale framings of the retired bits must not survive anywhere.` |
| `xtask/src/std_upstream.rs:214` | `harvey` | `/// while the chain still says `harvey`; once the chain is migrated the` |
| `xtask/src/std_upstream.rs:243` | `harvey` | `&format!("source = \"harvey\"\nfrom = \"{path}\"\n"),` |
| `xtask/src/std_upstream.rs:1011` | `harvey` | `let chain = "# the chain\nschema = 1\narch = \"amd64\"\nimage = \"chain\"\n\n[[file]]\npath = \"/init\"\nsource = \"harvey\"\nfrom = \"build/init\"\n";` |
| `xtask/src/rforkh.rs:16` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `xtask/src/rforkh.rs:152` | `retired` | `for retired in ["RFCKEY", "RFROBASE", "RFRANDMEM"] {` |
| `xtask/src/rforkh.rs:153` | `retired` | `assert!(!text.contains(retired), "retired flag {retired} must not appear in the header (CORR-04)");` |
| `xtask/src/bootstrap.rs:13` | `retired` | `/// The supply root for `arch`. The layout mirrors the retired Harvey tree` |
| `xtask/src/uregcheck.rs:11` | `retired` | `//! Phase 16 retired the external-tree resolver: the headers are the` |
| `xtask/src/image.rs:24` | `harvey` | `//! source = "harvey"       # harvey \| rust \| generated \| workspace \| tree` |
| `xtask/src/image.rs:62` | `harvey` | `//! source = "workspace"                     # optional: harvey (default) \| workspace` |
| `xtask/src/image.rs:133` | `harvey` | `/// Source path: tree-relative for `harvey`, workspace-relative for` |
| `xtask/src/image.rs:138` | `harvey` | `/// Octal mode string, e.g. `"0755"`.  Required for `harvey` and` |
| `xtask/src/image.rs:158` | `harvey` | `/// `harvey` (the resolved tree, the default) or `workspace` (one r9` |
| `xtask/src/image.rs:192` | `harvey` | `/// Where the directory comes from: `harvey` (the resolved tree, the` |
| `xtask/src/image.rs:213` | `harvey` | `/// be `harvey`.` |
| `xtask/src/image.rs:448` | `harvey` | `"image manifest for \"{image}\": entry {} source = \"harvey\" requires `mode` \` |
| `xtask/src/image.rs:454` | `harvey` | `reject_field(file, image, file.generator.as_deref(), "generator", "harvey")?;` |
| `xtask/src/image.rs:455` | `harvey` | `reject_field(file, image, file.replaces.as_deref(), "replaces", "harvey")?;` |
| `xtask/src/image.rs:456` | `harvey` | `reject_field(file, image, file.test.as_deref(), "test", "harvey")?;` |
| `xtask/src/image.rs:457` | `harvey` | `reject_generator_fields(file, image, "harvey")?;` |
| `xtask/src/image.rs:783` | `harvey` | `\"harvey\", \"workspace\""` |
| `xtask/src/image.rs:795` | `harvey` | `let harvey = \|source: Option<Source>\| source.unwrap_or(Source::Harvey) == Source::Harvey;` |
| `xtask/src/image.rs:799` | `harvey` | `file.generator.as_deref() == Some("ndb-template") && harvey(file.template_source)` |
| `xtask/src/image.rs:802` | `harvey` | `}) \|\| manifest.tree.iter().any(\|tree\| harvey(tree.source))` |
| `xtask/src/image.rs:876` | `harvey` | `/// `stage_dir` is recreated from scratch on every call.  Each `harvey`` |
| `xtask/src/image.rs:944` | `harvey` | `"image manifest for \"{}\": entry {} source = \"harvey\" needs a Harvey \` |
| `xtask/src/image.rs:1259` | `harvey` | `/// The 01-08 entry point (harvey-only manifests): the tree is also the` |
| `xtask/src/image.rs:2398` | `harvey` | `/// mtimes): every `harvey` source, every `rust`/`workspace` input, every` |
| `xtask/src/image.rs:2680` | `harvey` | `"\n[[file]]\npath = \"/{}\"\nsource = \"harvey\"\nfrom = \"{}\"\nmode = \"0{:o}\"\n",` |
| `xtask/src/image.rs:2765` | `harvey` | `"{name}: source must be harvey (the tree-relative archive)"` |
| `xtask/src/image.rs:2801` | `harvey` | `source = \"harvey\"` |
| `xtask/src/image.rs:2807` | `harvey` | `source = \"harvey\"` |
| `xtask/src/image.rs:3044` | `harvey` | `"`test` on a harvey entry",` |
| `xtask/src/image.rs:3482` | `harvey` | `fs::write(tree.join("amd64/bin/ps"), b"harvey-bytes").unwrap();` |
| `xtask/src/image.rs:3538` | `harvey` | `fs::write(tree.join("amd64/bin/other"), b"harvey-bytes").unwrap();` |
| `xtask/src/image.rs:3552` | `harvey` | `fs::write(tree.join("amd64/bin/rhello"), b"harvey-hello").unwrap();` |
| `xtask/src/image.rs:3674` | `harvey` | `vec![member("amd64/bin/ps", 1, "a"), member("amd64/bin/hfactotum", 100, "harvey-sha")];` |
| `xtask/src/image.rs:3712` | `harvey` | `fs::write(tree.join("amd64/bin/ps"), b"harvey-bytes").unwrap();` |
| `xtask/src/image.rs:3772` | `harvey` | `source = \"harvey\"` |
| `xtask/src/image.rs:3981` | `harvey` | `"printf 'label: DEMO\\nauthid: bootes\\nauthdom: DEMO-harvey\\nusers: 3\\n'"` |
| `xtask/src/image.rs:4009` | `harvey` | `printf 'authdomain-gen: generated %s: label=DEMO authdom=DEMO-harvey authid=bootes users=3\n' "$dir"` |
| `xtask/src/image.rs:4043` | `harvey` | `"ip=@GUESTV4@ sys=harvey dom=harvey.local ether=@ETHER@\nipmask=@MASKV4@\nipgw=@GWV4@\nipnet=harveynet ipmask=@MASKV4@ ipgw=@GWV4@ authdom=@AUTHDOM@ auth=127.0.0.1\n",` |
| `xtask/src/image.rs:4140` | `harvey` | `const SERVICES_LOCAL: &str = "ip=10.0.2.15 sys=harvey dom=harvey.local ether=52:54:00:12:34:56\nipmask=255.255.255.0\nipgw=10.0.2.2\n";` |
| `xtask/src/image.rs:4166` | `harvey` | `const COMPOSED_LOCAL: &str = "ip=10.0.2.15 sys=harvey dom=harvey.local ether=52:54:00:12:34:56\nipmask=255.255.255.0\nipgw=10.0.2.2\nipnet=harveynet ipmask=255.255.255.0 ipgw=10.0.2.2 authdom=DEMO-harvey auth=127.0.0.1\n";` |
| `xtask/src/std_overlay.rs:132` | `#[expect(dead_code)]` | `replacement: "        pub use unsupported::{current_os_id, set_name};\n    }\n    target_os = \"r9\" => {\n        mod r9;\n        pub use r9::{Thread, available_parallelism, current_os_id, sleep, yield_now, DEFAULT_MIN_STACK_SIZE};\n\n        #[expect(dead_code)]\n        mod unsupported;\n        pub use unsupported::set_name;\n    }\n    _ => {\n        mod unsupported;\n        pub use unsupported::{Thread, available_parallelism, current_os_id, set_name, sleep, yield_now, DEFAULT_MIN_STACK_SIZE};\n    }\n}",` |
| `xtask/src/main.rs:676` | `retired` | `// D-02 retired the elf32 objcopy conversion (the -kernel` |
| `xtask/src/main.rs:689` | `retired` | `32-bit objcopy conversion path is retired)"` |
| `xtask/src/main.rs:850` | `TODO` | `// TODO Choose UART at cmdline` |
| `xtask/src/main.rs:890` | `FIXME` | `// FIXME: This is not needed as of now, and will only work once the` |
| `xtask/src/main.rs:891` | `FIXME` | `// FIXME: disk.bin is also taken care of. Doesn't exist by default.` |
| `xtask/src/main.rs:920` | `retired` | `// R9_CPU env > TOML at emission) — the retired hardcoded` |
| `xtask/src/main.rs:1235` | `RETIRED` | `/// legs (SHEBANG-OK/REMOVE-OK/cpurc: RAN) are RETIRED with the fixture` |
| `xtask/src/main.rs:1239` | `retired` | `/// (`init: starting /bin/rc` absent) is retired too: the real cpurc` |
| `xtask/src/main.rs:1270` | `harvey` | `const BOOT_HELLO_MARKER: &str = "hello aarch64 harvey";` |
| `xtask/src/main.rs:2742` | `retired` | `// 19-01 failure-loop prohibition is retired here —` |
| `xtask/src/main.rs:3244` | `RETIRED` | `// /bin/rc` == 0) is RETIRED: the real cpurc exits after` |
| `xtask/src/main.rs:3249` | `retired` | `// retired with the fixture body (their #! proof is` |
| `xtask/src/main.rs:3296` | `retired` | `prompt (the retired 19-01 loop-prohibition's expected successor) — \` |
| `xtask/src/main.rs:5662` | `harvey` | `assert_eq!(negative_scan_hit_for(b"hello aarch64 harvey\r\n", false), None);` |
| `xtask/src/main.rs:5878` | `retired` | `// The retired annotated names ("x29 (frame_pointer):") must NOT match` |
| `xtask/src/gate.rs:22` | `harvey` | `//!    `GATE-FAIL harvey-tree-modified`;` |
| `xtask/src/gate.rs:505` | `harvey` | `"GATE-FAIL harvey-tree-modified — override tree {} changed during the gate \` |
| `xtask/src/gate.rs:802` | `harvey` | `"GATE-FAIL harvey-tree-modified — `nix store verify --no-trust {}` failed: {}",` |
