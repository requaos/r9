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

use r9_rebuild::supervisor::{MockProcessBackend, ProcessBackend, ProcessStatus, SupervisorState};

fn state() -> SupervisorState<MockProcessBackend> {
    SupervisorState::new(MockProcessBackend::new())
}

#[test]
fn switch_and_rollback_change_active_units() {
    let mut supervisor = state();
    let first = vec![daemon("a", "h1"), beacon("b", "h1")];
    let report = supervisor.switch("gen-0001", &first).unwrap();
    assert_eq!(report.gen_id, "gen-0001");
    assert_eq!(supervisor.current_generation(), Some("gen-0001"));
    assert_eq!(supervisor.previous_generation(), None);
    assert_eq!(supervisor.active_ids(), vec!["a".to_owned(), "b".to_owned()]);
    assert_eq!(supervisor.backend().running_ids(), vec!["a".to_owned(), "b".to_owned()]);

    let second = vec![daemon("a", "h2"), daemon("c", "h1")];
    supervisor.switch("gen-0002", &second).unwrap();
    assert_eq!(supervisor.current_generation(), Some("gen-0002"));
    assert_eq!(supervisor.previous_generation(), Some("gen-0001"));
    assert_eq!(supervisor.active_ids(), vec!["a".to_owned(), "c".to_owned()]);
    assert_eq!(supervisor.backend().running_ids(), vec!["a".to_owned(), "c".to_owned()]);

    supervisor.rollback("gen-0001", &first).unwrap();
    assert_eq!(supervisor.current_generation(), Some("gen-0001"));
    assert_eq!(supervisor.previous_generation(), Some("gen-0002"));
    assert_eq!(supervisor.active_ids(), vec!["a".to_owned(), "b".to_owned()]);
    assert_eq!(supervisor.backend().running_ids(), vec!["a".to_owned(), "b".to_owned()]);
    assert_eq!(supervisor.active_specs()[0].unit_hash, "h1");
}

#[test]
fn confirm_before_deadline_cancels_the_watchdog() {
    let mut supervisor = state();
    supervisor.switch("gen-0001", &[daemon("a", "h1")]).unwrap();
    supervisor.test("gen-0002", &[daemon("a", "h1"), daemon("b", "h1")], 100).unwrap();
    assert_eq!(supervisor.confirm(50), Some("gen-0002".to_owned()));
    assert!(supervisor.pending_test().is_none());
    let outcome = supervisor.tick(200).unwrap();
    assert!(outcome.rolled_back.is_none());
    assert_eq!(supervisor.current_generation(), Some("gen-0002"));
}

#[test]
fn confirm_at_deadline_before_tick_is_still_a_confirmation() {
    let mut supervisor = state();
    supervisor.switch("gen-0001", &[daemon("a", "h1")]).unwrap();
    supervisor.test("gen-0002", &[daemon("a", "h1"), daemon("b", "h1")], 100).unwrap();
    assert_eq!(supervisor.confirm(100), Some("gen-0002".to_owned()));
    let outcome = supervisor.tick(100).unwrap();
    assert!(outcome.rolled_back.is_none());
    assert_eq!(supervisor.current_generation(), Some("gen-0002"));
}

#[test]
fn tick_at_and_after_the_deadline_rolls_back() {
    for now in [100, 101] {
        let mut supervisor = state();
        let first = vec![daemon("a", "h1")];
        supervisor.switch("gen-0001", &first).unwrap();
        supervisor.test("gen-0002", &[daemon("a", "h2"), daemon("b", "h1")], 100).unwrap();
        let outcome = supervisor.tick(now).unwrap();
        assert_eq!(outcome.rolled_back, Some(("gen-0002".to_owned(), "gen-0001".to_owned())));
        assert_eq!(supervisor.current_generation(), Some("gen-0001"));
        assert_eq!(supervisor.previous_generation(), Some("gen-0002"));
        assert_eq!(supervisor.active_ids(), vec!["a".to_owned()]);
        assert_eq!(supervisor.backend().running_ids(), vec!["a".to_owned()]);
        assert!(!supervisor.backend().is_running("b"));
    }
}

#[test]
fn tick_before_deadline_keeps_the_test_pending() {
    let mut supervisor = state();
    supervisor.switch("gen-0001", &[daemon("a", "h1")]).unwrap();
    supervisor.test("gen-0002", &[daemon("a", "h1"), daemon("b", "h1")], 100).unwrap();
    let outcome = supervisor.tick(50).unwrap();
    assert!(outcome.rolled_back.is_none());
    assert!(supervisor.pending_test().is_some());
    assert_eq!(supervisor.current_generation(), Some("gen-0002"));
}

#[test]
fn pending_test_rejects_conflicting_operations() {
    let mut supervisor = state();
    supervisor.switch("gen-0001", &[daemon("a", "h1")]).unwrap();
    supervisor.test("gen-0002", &[daemon("a", "h1")], 100).unwrap();
    assert!(matches!(
        supervisor.switch("gen-0003", &[daemon("a", "h1")]),
        Err(SupervisorError::TestPending)
    ));
    assert!(matches!(
        supervisor.rollback("gen-0001", &[daemon("a", "h1")]),
        Err(SupervisorError::TestPending)
    ));
    assert!(matches!(
        supervisor.test("gen-0003", &[daemon("a", "h1")], 200),
        Err(SupervisorError::TestPending)
    ));
    assert!(supervisor.status(10).to_string().contains("state=testing"));
    assert_eq!(supervisor.confirm(10), Some("gen-0002".to_owned()));
    supervisor.switch("gen-0003", &[daemon("a", "h1")]).unwrap();
}

#[test]
fn start_failure_restores_the_prior_active_set() {
    let mut supervisor = state();
    supervisor.switch("gen-0001", &[daemon("a", "h1")]).unwrap();
    supervisor.backend_mut().fail_next_start("b");
    let err = supervisor.switch("gen-0002", &[daemon("a", "h1"), daemon("b", "h1")]).unwrap_err();
    match err {
        SupervisorError::ReconcileFailed { restored, restore_errors, .. } => {
            assert!(restored);
            assert!(restore_errors.is_empty());
        }
        other => panic!("expected reconcile failure, got {other:?}"),
    }
    assert_eq!(supervisor.current_generation(), Some("gen-0001"));
    assert_eq!(supervisor.previous_generation(), None);
    assert_eq!(supervisor.active_ids(), vec!["a".to_owned()]);
    assert_eq!(supervisor.backend().running_ids(), vec!["a".to_owned()]);
}

#[test]
fn stop_failure_restores_the_prior_active_set() {
    let mut supervisor = state();
    supervisor.switch("gen-0001", &[daemon("a", "h1"), daemon("b", "h1")]).unwrap();
    supervisor.backend_mut().fail_next_stop("b");
    let err = supervisor.switch("gen-0002", &[daemon("a", "h1")]).unwrap_err();
    assert!(matches!(err, SupervisorError::ReconcileFailed { restored: true, .. }));
    assert_eq!(supervisor.current_generation(), Some("gen-0001"));
    assert_eq!(supervisor.active_ids(), vec!["a".to_owned(), "b".to_owned()]);
    assert_eq!(supervisor.backend().running_ids(), vec!["a".to_owned(), "b".to_owned()]);
}

#[test]
fn failed_test_reconciliation_leaves_the_previous_generation_active() {
    let mut supervisor = state();
    supervisor.switch("gen-0001", &[daemon("a", "h1")]).unwrap();
    supervisor.backend_mut().fail_next_start("b");
    let err =
        supervisor.test("gen-0002", &[daemon("a", "h1"), daemon("b", "h1")], 100).unwrap_err();
    assert!(matches!(err, SupervisorError::ReconcileFailed { restored: true, .. }));
    assert_eq!(supervisor.current_generation(), Some("gen-0001"));
    assert_eq!(supervisor.previous_generation(), None);
    assert!(supervisor.pending_test().is_none());
    assert_eq!(supervisor.active_ids(), vec!["a".to_owned()]);
}

#[test]
fn crashed_unit_restart_leaves_healthy_units_untouched() {
    let mut supervisor = state();
    supervisor
        .switch("gen-0001", &[daemon("a", "h1"), daemon("b", "h1"), daemon("c", "h1")])
        .unwrap();
    supervisor.backend_mut().crash("b");
    assert_eq!(supervisor.backend_mut().status("b").unwrap(), ProcessStatus::Crashed);
    let outcome = supervisor.tick(0).unwrap();
    assert_eq!(outcome.restarted, vec!["b".to_owned()]);
    assert!(outcome.rolled_back.is_none());
    assert_eq!(
        supervisor.backend().running_ids(),
        vec!["a".to_owned(), "b".to_owned(), "c".to_owned()]
    );
    assert!(supervisor.backend().crashed_ids().is_empty());
}

#[test]
fn status_output_is_deterministic_and_sorted() {
    let mut supervisor = state();
    supervisor.switch("gen-0001", &[daemon("b", "h1"), daemon("a", "h1")]).unwrap();
    let first = supervisor.status(0).to_string();
    let second = supervisor.status(0).to_string();
    assert_eq!(first, second);
    assert!(first.contains("gen=gen-0001 previous=- state=stable units=a,b"));

    supervisor.test("gen-0002", &[daemon("a", "h1")], 100).unwrap();
    let testing = supervisor.status(40).to_string();
    assert!(testing.contains("state=testing(revert_to=gen-0001,deadline=100,remaining=60)"));
    assert!(testing.contains("units=a"));
}

#[test]
fn test_requires_a_current_generation() {
    let mut supervisor = state();
    let err = supervisor.test("gen-0001", &[daemon("a", "h1")], 100).unwrap_err();
    assert!(matches!(err, SupervisorError::NoCurrentGeneration));
}

#[test]
fn rollback_to_the_current_generation_is_rejected() {
    let mut supervisor = state();
    supervisor.switch("gen-0001", &[daemon("a", "h1")]).unwrap();
    let err = supervisor.rollback("gen-0001", &[daemon("a", "h1")]).unwrap_err();
    assert!(matches!(err, SupervisorError::AlreadyCurrent(_)));
}

#[test]
fn confirm_without_a_pending_test_is_a_no_op() {
    let mut supervisor = state();
    assert_eq!(supervisor.confirm(0), None);
    assert!(supervisor.pending_test().is_none());
}

#[test]
fn changed_unit_restarts_with_the_new_spec() {
    let mut supervisor = state();
    supervisor.switch("gen-0001", &[daemon("a", "h1")]).unwrap();
    let report = supervisor.switch("gen-0002", &[daemon("a", "h2")]).unwrap();
    assert_eq!(report.stopped, vec!["a".to_owned()]);
    assert_eq!(report.started, vec!["a".to_owned()]);
    assert_eq!(supervisor.active_specs()[0].unit_hash, "h2");
    assert_eq!(supervisor.backend().running_ids(), vec!["a".to_owned()]);
}
