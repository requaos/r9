#![forbid(unsafe_code)]

use r9_nixcfg::{MemoryLoader, evaluate_node_config};
use r9_rebuild::generation::{UnitKind, UnitSpec, compile_generation};
use r9_rebuild::supervisor::{SupervisorError, compute_reconcile_plan};

fn unit(id: &str, kind: UnitKind, hash: &str) -> UnitSpec {
    UnitSpec {
        id: id.to_owned(),
        kind,
        unit_hash: hash.to_owned(),
        bin: format!("/bin/{id}"),
        args: Vec::new(),
    }
}

fn daemon(id: &str, hash: &str) -> UnitSpec {
    unit(id, UnitKind::Daemon, hash)
}

fn beacon(id: &str, hash: &str) -> UnitSpec {
    unit(id, UnitKind::Beacon, hash)
}

fn gpu_config(enabled: bool) -> String {
    format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "gpu04"; domain = "acme.r9"; }};
          mesh.join.enable = true;
          services.venti = {{
            enable = true;
            arenas = [ "/dev/nvme0n1/arenas0" ];
            index = [ "/dev/nvme0n1/isect0" ];
          }};
          services.cpu.enable = true;
          services.gpu.enable = {enabled};
          system.stateVersion = "2026.12";
        }}
        "#
    )
}

fn compile_gpu(gen_num: u32, enabled: bool) -> r9_rebuild::generation::GenerationBundle {
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/configuration.nix", gpu_config(enabled));
    let evaluated = evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64").unwrap();
    compile_generation(gen_num, &evaluated).unwrap()
}

#[test]
fn empty_to_populated_starts_daemons_before_beacons() {
    let desired = vec![beacon("b", "h1"), daemon("a", "h1")];
    let plan = compute_reconcile_plan(&[], &desired).unwrap();
    assert!(plan.kept.is_empty());
    assert!(plan.stopped.is_empty());
    assert_eq!(
        plan.started.iter().map(|unit| unit.id.as_str()).collect::<Vec<_>>(),
        vec!["a", "b"]
    );
}

#[test]
fn populated_to_empty_stops_beacons_before_daemons() {
    let active = vec![daemon("a", "h1"), beacon("b", "h1")];
    let plan = compute_reconcile_plan(&active, &[]).unwrap();
    assert!(plan.kept.is_empty());
    assert!(plan.started.is_empty());
    assert_eq!(plan.stopped, vec!["b".to_owned(), "a".to_owned()]);
}

#[test]
fn unchanged_units_are_kept_without_actions() {
    let active = vec![daemon("a", "h1"), beacon("b", "h1")];
    let desired = vec![beacon("b", "h1"), daemon("a", "h1")];
    let plan = compute_reconcile_plan(&active, &desired).unwrap();
    assert_eq!(plan.kept, vec!["a".to_owned(), "b".to_owned()]);
    assert!(plan.stopped.is_empty());
    assert!(plan.started.is_empty());
}

#[test]
fn changed_units_are_stopped_and_restarted() {
    let active = vec![daemon("a", "h1")];
    let desired = vec![daemon("a", "h2")];
    let plan = compute_reconcile_plan(&active, &desired).unwrap();
    assert!(plan.kept.is_empty());
    assert_eq!(plan.stopped, vec!["a".to_owned()]);
    assert_eq!(plan.started.len(), 1);
    assert_eq!(plan.started[0].id, "a");
    assert_eq!(plan.started[0].unit_hash, "h2");
}

#[test]
fn mixed_changes_have_deterministic_class_ordering() {
    let active =
        vec![daemon("z", "old"), beacon("y", "old"), daemon("a", "old"), beacon("b", "old")];
    let desired =
        vec![beacon("y", "new"), daemon("z", "new"), beacon("b", "new"), daemon("a", "new")];
    let plan = compute_reconcile_plan(&active, &desired).unwrap();
    assert_eq!(plan.stopped, vec!["b".to_owned(), "y".to_owned(), "a".to_owned(), "z".to_owned()]);
    assert_eq!(
        plan.started.iter().map(|unit| unit.id.as_str()).collect::<Vec<_>>(),
        vec!["a", "z", "b", "y"]
    );
}

#[test]
fn added_removed_and_kept_units_are_classified() {
    let active = vec![daemon("keep", "h"), daemon("remove", "h"), beacon("old-beacon", "h")];
    let desired = vec![daemon("keep", "h"), daemon("add", "h"), beacon("new-beacon", "h")];
    let plan = compute_reconcile_plan(&active, &desired).unwrap();
    assert_eq!(plan.kept, vec!["keep".to_owned()]);
    assert_eq!(plan.stopped, vec!["old-beacon".to_owned(), "remove".to_owned()]);
    assert_eq!(
        plan.started.iter().map(|unit| unit.id.as_str()).collect::<Vec<_>>(),
        vec!["add", "new-beacon"]
    );
}

#[test]
fn duplicate_active_ids_are_rejected() {
    let active = vec![daemon("dup", "h1"), beacon("dup", "h2")];
    let err = compute_reconcile_plan(&active, &[]).unwrap_err();
    assert!(matches!(
        err,
        SupervisorError::DuplicateUnitId { side: "active", ref id } if id == "dup"
    ));
}

#[test]
fn duplicate_desired_ids_are_rejected() {
    let desired = vec![daemon("dup", "h1"), beacon("dup", "h2")];
    let err = compute_reconcile_plan(&[], &desired).unwrap_err();
    assert!(matches!(
        err,
        SupervisorError::DuplicateUnitId { side: "desired", ref id } if id == "dup"
    ));
}

#[test]
fn nix2_example_only_the_gpu_beacon_changes() {
    let before = compile_gpu(41, false);
    let after = compile_gpu(42, true);
    let plan = compute_reconcile_plan(&before.compiled.units, &after.compiled.units).unwrap();
    assert!(plan.stopped.is_empty());
    assert!(plan.kept.contains(&"venti".to_owned()));
    assert!(plan.kept.contains(&"exportfs.cpu".to_owned()));
    assert!(plan.kept.contains(&"discover".to_owned()));
    assert_eq!(plan.started.len(), 1);
    assert_eq!(plan.started[0].id, "beacon.gpu");
    assert_eq!(plan.started[0].kind, UnitKind::Beacon);
}

#[test]
fn identical_generations_produce_an_empty_plan() {
    let bundle = compile_gpu(41, true);
    let plan = compute_reconcile_plan(&bundle.compiled.units, &bundle.compiled.units).unwrap();
    assert_eq_all_kept(&plan.kept);
    assert!(plan.stopped.is_empty());
    assert!(plan.started.is_empty());
}

fn assert_eq_all_kept(kept: &[String]) {
    let mut sorted = kept.to_vec();
    sorted.sort();
    assert_eq!(kept, sorted);
}
