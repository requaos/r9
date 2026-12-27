//! The hooks of a generation (LB-1): the files under `hooks/`, and
//! `hooks.manifest`.

use std::fs;
use std::path::PathBuf;

use r9_nixcfg::{EvaluatedGeneration, MemoryLoader, evaluate_node_config};
use r9_rebuild::generation::{
    CompiledHook, GenerationRoot, Hook, PHASE_ACTIVATION, PHASE_POST_BOOT, PHASE_PRE_ACTIVATION,
    compile_hooks, compile_units, hooks_manifest, parse_hooks_manifest,
};

const HOOKS: &str = r#"
  boot.preActivationCommands = [ "bind -a '#l' /net" "bind -a '#I' /net" ];
  boot.postBootCommands = [ "echo hook01 up" ];
  system.activationScripts = {
    motd = "echo welcome";
    "late.sweep" = "sweep -q\ntrue";
  };
  system.activationContinueOnError = [
    "boot.postBootCommands"
    "system.activationScripts/late.sweep"
  ];
"#;

fn evaluate(body: &str) -> EvaluatedGeneration {
    let config = format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "hook01"; domain = "glenda.r9"; }};
          mesh.authority.enable = true;
          {body}
          system.stateVersion = "2026.12";
        }}
        "#
    );
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/configuration.nix", config);
    evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64").expect("valid config")
}

fn hooks_of(body: &str) -> Vec<Hook> {
    compile_hooks(&evaluate(body).spec).into_iter().map(|compiled| compiled.hook).collect()
}

fn ids(hooks: &[Hook]) -> Vec<String> {
    hooks.iter().map(Hook::id).collect()
}

fn blake3(text: &str) -> String {
    crypto::mac::blake3_hash(text.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn temp_root(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "r9-rebuild-hooks-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn hooks_are_compiled_in_phase_order_and_named_by_their_option() {
    let hooks = hooks_of(HOOKS);
    assert_eq!(
        ids(&hooks),
        [
            "boot.preActivationCommands",
            "system.activationScripts/late.sweep",
            "system.activationScripts/motd",
            "boot.postBootCommands",
        ]
    );
    assert_eq!(hooks.iter().map(|hook| hook.order).collect::<Vec<_>>(), [1, 2, 3, 4]);
    assert_eq!(
        hooks.iter().map(|hook| hook.phase).collect::<Vec<_>>(),
        [PHASE_PRE_ACTIVATION, PHASE_ACTIVATION, PHASE_ACTIVATION, PHASE_POST_BOOT]
    );
    assert_eq!(
        hooks.iter().map(|hook| hook.continue_on_error).collect::<Vec<_>>(),
        [false, true, false, true]
    );
    assert_eq!(hooks[0].name, None);
    assert_eq!(hooks[1].name.as_deref(), Some("late.sweep"));
    assert_eq!(hooks[0].relative_path(), "hooks/boot.preActivationCommands");
    assert_eq!(hooks[1].relative_path(), "hooks/system.activationScripts/late.sweep");
    assert_eq!(hooks[3].relative_path(), "hooks/boot.postBootCommands");
    for hook in &hooks {
        assert_eq!(hook.hash.len(), 64, "{}", hook.id());
    }
}

#[test]
fn hook_text_is_the_lines_of_its_phase_or_the_script_verbatim() {
    let texts: Vec<String> =
        compile_hooks(&evaluate(HOOKS).spec).into_iter().map(|compiled| compiled.text).collect();
    assert_eq!(
        texts,
        [
            "bind -a '#l' /net\nbind -a '#I' /net\n",
            "sweep -q\ntrue\n",
            "echo welcome\n",
            "echo hook01 up\n",
        ]
    );
    assert_eq!(hooks_of("").len(), 0, "an empty phase is no hook");
    assert_eq!(ids(&hooks_of("boot.postBootCommands = [ \"\" ];")), ["boot.postBootCommands"]);
}

#[test]
fn networking_interfaces_compile_a_generated_network_hook() {
    let body = r#"
      networking = {
        interfaces = {
          ether0.ipv4 = "dhcp";
          ether1 = { ipv4 = "dhcp"; ipv6LinkLocal = true; };
          ether2 = { ipv4 = { address = "10.20.0.4/24"; gateway = "10.20.0.1"; }; ipv6LinkLocal = false; };
          ether3 = { ipv4 = "none"; ipv6LinkLocal = true; };
        };
      };
    "#;
    let evaluated = evaluate(body);
    let hooks = compile_hooks(&evaluated.spec);
    let network = hooks
        .iter()
        .find(|hook| hook.hook.name.as_deref() == Some("r9-network"))
        .expect("generated network hook");
    assert_eq!(network.hook.phase, PHASE_ACTIVATION);
    let text = &network.text;
    for needle in [
        "if(! /bin/test -e /net/ipifc){",
        "/bin/bind -a '#l' /net || echo -n",
        "/bin/bind -a '#I' /net || echo -n",
        "/bin/ipconfig loopback /dev/null || echo -n",
        "/bin/ipconfig -L -6 -h hook01 ether /net/ether0 >/tmp/ipconfig-ether0.log >[2=1] &",
        "/bin/ipconfig -L -6 -h hook01 ether /net/ether1 >/tmp/ipconfig-ether1.log >[2=1] &",
        "/bin/ipconfig -g \"10.20.0.1\" -h hook01 ether /net/ether2 add \"10.20.0.4\" \"24\" || echo 'r9-network: ether2 configure failed'",
        "/bin/ipconfig -6 -h hook01 ether /net/ether3 || echo 'r9-network: ether3 ipv6 failed'",
    ] {
        assert!(text.contains(needle), "network hook missing {needle:?}\n{text}");
    }
    assert!(!text.contains("ether2 -6"), "ipv6LinkLocal=false disables per-interface -6");
    assert!(!text.contains("/net/ether2 >/tmp/ipconfig"), "static ether2 is configured synchronously");
    // The generated hook is ordered with the other activation scripts.
    let hook_ids: Vec<String> = hooks.iter().map(|hook| hook.hook.id()).collect();
    assert_eq!(hook_ids, ["system.activationScripts/r9-network"]);
    let combined = hooks_of(&format!("{body} system.activationScripts = {{ motd = \"echo hi\"; }};"));
    assert_eq!(
        ids(&combined),
        ["system.activationScripts/motd", "system.activationScripts/r9-network"]
    );
}

#[test]
fn networking_interfaces_compile_multiple_addresses_on_one_interface() {
    let body = r#"
      networking = {
        interfaces = {
          ether0.ipv4 = { address = "10.121.0.1/24 10.120.0.11/24"; };
          ether1 = { ipv4 = { address = "10.122.0.2/24,10.120.0.12/24"; }; ipv6LinkLocal = false; };
          ether2 = { ipv4 = { address = "10.123.0.3/24"; }; };
        };
      };
    "#;
    let evaluated = evaluate(body);
    let hooks = compile_hooks(&evaluated.spec);
    let text = &hooks
        .iter()
        .find(|hook| hook.hook.name.as_deref() == Some("r9-network"))
        .expect("generated network hook")
        .text;
    for needle in [
        "r9ifc=`{/bin/cat /net/ipifc/clone}",
        "/bin/echo bind ether /net/ether0 > /net/ipifc/$r9ifc/ctl || echo 'r9-network: ether0 configure failed'",
        "/bin/echo add \"10.121.0.1\" \"255.255.255.0\" > /net/ipifc/$r9ifc/ctl || echo 'r9-network: ether0 configure failed'",
        "/bin/echo add \"10.120.0.11\" \"255.255.255.0\" > /net/ipifc/$r9ifc/ctl || echo 'r9-network: ether0 configure failed'",
        "/bin/echo ra6 recvra 1 > /net/ipifc/$r9ifc/ctl || echo 'r9-network: ether0 ipv6 failed'",
        "/bin/echo bind ether /net/ether1 > /net/ipifc/$r9ifc/ctl || echo 'r9-network: ether1 configure failed'",
        "/bin/echo add \"10.122.0.2\" \"255.255.255.0\" > /net/ipifc/$r9ifc/ctl || echo 'r9-network: ether1 configure failed'",
        "/bin/echo add \"10.120.0.12\" \"255.255.255.0\" > /net/ipifc/$r9ifc/ctl || echo 'r9-network: ether1 configure failed'",
        "/bin/ipconfig -6 -h hook01 ether /net/ether2 add \"10.123.0.3\" \"24\" || echo 'r9-network: ether2 configure failed'",
    ] {
        assert!(text.contains(needle), "network hook missing {needle:?}\n{text}");
    }
    let ether0 = text.find("add \"10.121.0.1\"").expect("first ether0 address");
    let ether0_pair = text.find("add \"10.120.0.11\"").expect("pair-share ether0 address");
    assert!(ether0 < ether0_pair, "relay address must precede pair-share address\n{text}");
    assert!(!text.contains("ether1 ipv6 failed"), "ipv6LinkLocal=false disables ether1 ra6\n{text}");
    assert!(!text.contains("ether0 >/tmp/ipconfig"), "multi-address ether0 binds one ipifc conv\n{text}");
    let multi = compile_hooks(
        &evaluate(r#"networking = { interfaces.ether0.ipv4 = { address = "10.0.0.1/24 10.0.0.2/33"; }; };"#)
            .spec,
    );
    let text = &multi[0].text;
    assert!(text.contains("invalid ipv4 config for ether0"), "{text}");
}

#[test]
fn a_generation_writes_its_hooks_and_a_manifest_that_reads_back() {
    let root = temp_root("disk");
    let evaluated = evaluate(HOOKS);
    let compiled: Vec<CompiledHook> = compile_hooks(&evaluated.spec);
    let gens = GenerationRoot::new(&root);
    gens.write_generation(&evaluated, false, 10).expect("gen 1");
    let dir = gens.gen_path(1);
    for hook in &compiled {
        assert_eq!(fs::read_to_string(dir.join(hook.hook.relative_path())).unwrap(), hook.text);
    }
    let hashes: Vec<&str> = compiled.iter().map(|hook| hook.hook.hash.as_str()).collect();
    let manifest = fs::read_to_string(dir.join("hooks.manifest")).unwrap();
    assert_eq!(
        manifest,
        format!(
            "R9HOOKS01\n\
             hook\tboot.preActivationCommands\t1\t-\t0\t{0}\n\
             hook\tsystem.activationScripts\t2\tlate.sweep\t1\t{1}\n\
             hook\tsystem.activationScripts\t3\tmotd\t0\t{2}\n\
             hook\tboot.postBootCommands\t4\t-\t1\t{3}\n",
            hashes[0], hashes[1], hashes[2], hashes[3]
        )
    );
    // A hook's hash is the BLAKE3 of the bytes the generation holds.
    for hook in &compiled {
        assert_eq!(hook.hook.hash, blake3(&hook.text), "{}", hook.hook.id());
    }
    let hooks: Vec<Hook> = compiled.into_iter().map(|compiled| compiled.hook).collect();
    assert_eq!(parse_hooks_manifest(&manifest).unwrap(), hooks);
    assert_eq!(gens.read_hooks(1).unwrap(), hooks);
    assert_eq!(hooks_manifest(&hooks), manifest);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_generation_without_hooks_has_an_empty_manifest_and_no_hooks_directory() {
    let root = temp_root("bare");
    let evaluated = evaluate("");
    let gens = GenerationRoot::new(&root);
    gens.write_generation(&evaluated, false, 10).expect("gen 1");
    assert_eq!(fs::read_to_string(gens.gen_path(1).join("hooks.manifest")).unwrap(), "R9HOOKS01\n");
    assert!(!gens.gen_path(1).join("hooks").exists());
    assert_eq!(gens.read_hooks(1).unwrap(), Vec::<Hook>::new());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_changed_hook_changes_the_generation_digest_and_nothing_else() {
    let base = compile_units(1, &evaluate(HOOKS)).unwrap();
    let text = compile_units(1, &evaluate(&HOOKS.replacen("echo welcome", "echo welcome home", 1)))
        .unwrap();
    let tolerated = compile_units(
        1,
        &evaluate(&HOOKS.replacen(
            "system.activationContinueOnError = [",
            "system.activationContinueOnError = [ \"boot.preActivationCommands\"",
            1,
        )),
    )
    .unwrap();
    assert_ne!(base.blake3_digest, text.blake3_digest);
    assert_ne!(base.blake3_digest, tolerated.blake3_digest);
    assert_eq!((base.units, base.service_files.clone()), (text.units, text.service_files));
}

#[test]
fn a_torn_manifest_is_refused() {
    let good = hooks_manifest(&hooks_of(HOOKS));
    assert!(parse_hooks_manifest(&good).is_ok());
    let torn: Vec<(String, &str)> = vec![
        (String::new(), "empty"),
        ("hook\tboot.postBootCommands\t1\t-\t0\tabc\n".to_owned(), "no header"),
        ("R9HOOKS00\n".to_owned(), "another version"),
        (
            format!(
                "R9HOOKS01\nhook\tboot.preActivationCommands\t1\tmotd\t0\t{}\n",
                "a".repeat(64)
            ),
            "a name on a list phase",
        ),
        (
            format!("R9HOOKS01\nhook\tboot.preActivationCommands\t1\t-\t0\t{}\n", "a".repeat(63)),
            "a short hash",
        ),
        (
            format!("R9HOOKS01\nhook\tboot.preActivationCommands\t1\t-\t0\t{}\n", "g".repeat(64)),
            "a hash that is not hex",
        ),
        (
            format!("R9HOOKS01\nhook\tboot.preActivationCommands\t2\t-\t0\t{}\n", "a".repeat(64)),
            "orders start at one",
        ),
        (
            format!(
                "R9HOOKS01\nhook\tboot.preActivationCommands\t1\t-\t0\t{}\nhook\tboot.postBootCommands\t3\t-\t0\t{}\n",
                "a".repeat(64),
                "a".repeat(64)
            ),
            "orders do not skip",
        ),
        (
            format!("R9HOOKS01\nhook\tboot.preActivationCommands\t1\t-\t2\t{}\n", "a".repeat(64)),
            "continue is 0 or 1",
        ),
        (
            format!(
                "R9HOOKS01\nhook\tboot.postBootCommands\t1\t-\t0\t{0}\nhook\tboot.preActivationCommands\t2\t-\t0\t{0}\n",
                "a".repeat(64)
            ),
            "pre-activation after post-boot",
        ),
        (
            format!(
                "R9HOOKS01\nhook\tsystem.activationScripts\t1\tzeta\t0\t{0}\nhook\tsystem.activationScripts\t2\talpha\t0\t{0}\n",
                "a".repeat(64)
            ),
            "scripts out of name order",
        ),
        (
            format!(
                "R9HOOKS01\nhook\tboot.preActivationCommands\t1\t-\t0\t{0}\nhook\tboot.preActivationCommands\t2\t-\t0\t{0}\n",
                "a".repeat(64)
            ),
            "a list phase twice",
        ),
        (
            format!("R9HOOKS01\nunit\tboot.preActivationCommands\t1\t-\t0\t{}\n", "a".repeat(64)),
            "another record",
        ),
        (
            format!("R9HOOKS01\nhook\tboot.preActivationCommands\t1\t-\t0\t{}\n", "a".repeat(64))
                .replace("hook\t", ""),
            "a missing field",
        ),
    ];
    assert_eq!(parse_hooks_manifest("R9HOOKS01\n").unwrap(), Vec::<Hook>::new());
    for (text, what) in torn {
        let error = parse_hooks_manifest(&text).unwrap_err();
        assert!(error.to_string().starts_with("hooks.manifest:"), "{what}: {error}");
    }
}
