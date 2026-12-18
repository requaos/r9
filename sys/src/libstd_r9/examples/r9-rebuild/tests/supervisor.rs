use r9_rebuild::generation::{UnitKind, UnitSpec};
use r9_rebuild::supervisor::{
    HostProcessLauncher, MockProcessLauncher, ProcessLauncher, SessionChange, SessionPending,
    SupervisorError, SupervisorState, compute_reconcile_plan, is_session_owned, is_stateful_unit,
    validate_argv_bound,
};

fn unit(id: &str, kind: UnitKind, hash: &str) -> UnitSpec {
    UnitSpec {
        id: id.to_owned(),
        kind,
        unit_hash: hash.to_owned(),
        bin: format!("/bin/{id}"),
        args: vec!["-c".to_owned(), format!("/cfg/{id}.cfg")],
    }
}

fn daemon(id: &str, hash: &str) -> UnitSpec {
    unit(id, UnitKind::Daemon, hash)
}

fn beacon(id: &str, hash: &str) -> UnitSpec {
    unit(id, UnitKind::Beacon, hash)
}

#[test]
fn unchanged_units_are_kept_with_zero_actions() {
    let active = vec![
        daemon("discover", "d1"),
        daemon("venti", "v1"),
        beacon("beacon.venti", "b1"),
    ];
    let desired = vec![
        daemon("discover", "d1"),
        daemon("venti", "v1"),
        beacon("beacon.venti", "b1"),
        beacon("beacon.gpu", "g1"),
    ];
    let plan = compute_reconcile_plan(&active, &desired).unwrap();
    assert_eq!(plan.kept, vec!["beacon.venti", "discover", "venti"]);
    assert!(plan.stopped.is_empty());
    assert!(plan.reloaded.is_empty());
    assert_eq!(plan.started.len(), 1);
    assert_eq!(plan.started[0].id, "beacon.gpu");
}

#[test]
fn beacons_stop_before_daemons_and_daemons_start_before_beacons() {
    let active = vec![
        beacon("beacon.a", "1"),
        daemon("daemon.a", "1"),
        beacon("beacon.b", "1"),
        daemon("daemon.b", "1"),
    ];
    let stopped = compute_reconcile_plan(&active, &[]).unwrap();
    assert_eq!(stopped.stopped, vec!["beacon.a", "beacon.b", "daemon.a", "daemon.b"]);

    let started = compute_reconcile_plan(&[], &active).unwrap();
    let ids: Vec<&str> = started.started.iter().map(|unit| unit.id.as_str()).collect();
    assert_eq!(ids, vec!["daemon.a", "daemon.b", "beacon.a", "beacon.b"]);
}

#[test]
fn stateful_units_reload_in_place_instead_of_restarting() {
    let active = vec![
        daemon("venti", "a1"),
        daemon("fossil", "a1"),
        daemon("exportfs.cpu", "a1"),
        daemon("discover", "a1"),
    ];
    let desired = vec![
        daemon("venti", "b2"),
        daemon("fossil", "b2"),
        daemon("exportfs.cpu", "b2"),
        daemon("discover", "b2"),
    ];
    let plan = compute_reconcile_plan(&active, &desired).unwrap();
    let reloaded: Vec<&str> = plan.reloaded.iter().map(|unit| unit.id.as_str()).collect();
    assert_eq!(reloaded, vec!["exportfs.cpu", "fossil", "venti"]);
    assert_eq!(plan.stopped, vec!["discover"]);
    assert_eq_started(&plan.started, &["discover"]);
    assert!(is_stateful_unit("venti"));
    assert!(is_stateful_unit("fossil"));
    assert!(is_stateful_unit("exportfs.dom"));
    assert!(!is_stateful_unit("beacon.venti"));
}

fn assert_eq_started(started: &[UnitSpec], expected: &[&str]) {
    let ids: Vec<&str> = started.iter().map(|unit| unit.id.as_str()).collect();
    assert_eq!(ids, expected);
}

#[test]
fn supervisor_switch_preserves_stateful_processes() {
    let mut supervisor = SupervisorState::new(MockProcessLauncher::new());
    let gen1 = vec![daemon("venti", "v1"), daemon("discover", "d1")];
    supervisor.switch("gen-0001", &gen1).unwrap();
    assert!(supervisor.backend().is_running("venti"));

    let gen2 = vec![daemon("venti", "v2"), daemon("discover", "d2")];
    let report = supervisor.switch("gen-0002", &gen2).unwrap();
    assert_eq!(report.reloaded, vec!["venti"]);
    assert_eq!(report.stopped, vec!["discover"]);
    assert_eq!(report.started, vec!["discover"]);
    assert!(supervisor.backend().is_running("venti"));
    assert_eq!(supervisor.backend().reload_order(), &["venti".to_owned()]);
    assert!(!supervisor.backend().stop_order().contains(&"venti".to_owned()));
    assert_eq!(supervisor.current_generation(), Some("gen-0002"));
}

#[test]
fn test_watchdog_rolls_back_without_confirm() {
    let mut supervisor = SupervisorState::new(MockProcessLauncher::new());
    let gen1 = vec![daemon("venti", "v1"), beacon("beacon.venti", "b1")];
    let gen2 = vec![daemon("venti", "v2"), beacon("beacon.gpu", "g2")];
    supervisor.switch("gen-0001", &gen1).unwrap();
    supervisor.test("gen-0002", &gen2, 100).unwrap();
    assert_eq!(supervisor.pending_test().unwrap().target, "gen-0002");

    let outcome = supervisor.tick(101).unwrap();
    assert_eq!(outcome.rolled_back, Some(("gen-0002".to_owned(), "gen-0001".to_owned())));
    assert_eq!(supervisor.current_generation(), Some("gen-0001"));
    assert_eq!(supervisor.active_ids(), vec!["beacon.venti", "venti"]);
    assert!(supervisor.pending_test().is_none());
}

#[test]
fn confirm_disarms_the_watchdog() {
    let mut supervisor = SupervisorState::new(MockProcessLauncher::new());
    supervisor.switch("gen-0001", &[daemon("venti", "v1")]).unwrap();
    supervisor.test("gen-0002", &[daemon("venti", "v2")], 10).unwrap();
    assert_eq!(supervisor.confirm(5).as_deref(), Some("gen-0002"));
    assert!(supervisor.pending_test().is_none());
    let outcome = supervisor.tick(1000).unwrap();
    assert!(outcome.rolled_back.is_none());
    assert_eq!(supervisor.current_generation(), Some("gen-0002"));
}

#[test]
fn crashed_units_are_restarted_on_tick() {
    let mut supervisor = SupervisorState::new(MockProcessLauncher::new());
    supervisor.switch("gen-0001", &[daemon("venti", "v1"), beacon("beacon.venti", "b1")]).unwrap();
    supervisor.backend_mut().crash("venti");
    let outcome = supervisor.tick(1).unwrap();
    assert_eq!(outcome.restarted, vec!["venti"]);
    assert!(supervisor.backend().is_running("venti"));
}

#[test]
fn a_failed_start_restores_the_previous_unit_set() {
    let mut supervisor = SupervisorState::new(MockProcessLauncher::new());
    supervisor.switch("gen-0001", &[daemon("venti", "v1")]).unwrap();
    supervisor.backend_mut().fail_next_start("beacon.gpu");
    let desired = vec![daemon("venti", "v2"), beacon("beacon.gpu", "g1")];
    let error = supervisor.switch("gen-0002", &desired).unwrap_err();
    assert!(matches!(error, SupervisorError::ReconcileFailed { restored: true, .. }));
    assert_eq!(supervisor.current_generation(), Some("gen-0001"));
    assert_eq!(supervisor.active_ids(), vec!["venti"]);
    assert!(supervisor.backend().is_running("venti"));
}

#[test]
fn argv_bound_is_checked_before_any_spawn() {
    let mut spec = daemon("venti", "v1");
    spec.args.push("x".repeat(96));
    assert!(validate_argv_bound(&spec).is_ok());
    spec.args.push("y".repeat(97));
    let error = validate_argv_bound(&spec).unwrap_err();
    assert!(matches!(error, SupervisorError::StartFailed { .. }));

    let mut long_bin = daemon("venti", "v1");
    long_bin.bin = format!("/bin/{}", "z".repeat(96));
    assert!(validate_argv_bound(&long_bin).is_err());
}

#[test]
fn duplicate_unit_ids_are_rejected_on_either_side() {
    let duplicate = vec![daemon("venti", "v1"), daemon("venti", "v2")];
    assert!(matches!(
        compute_reconcile_plan(&duplicate, &[]).unwrap_err(),
        SupervisorError::DuplicateUnitId { side: "active", .. }
    ));
    assert!(matches!(
        compute_reconcile_plan(&[], &duplicate).unwrap_err(),
        SupervisorError::DuplicateUnitId { side: "desired", .. }
    ));
}

#[test]
fn rollback_and_double_test_guards_are_enforced() {
    let mut supervisor = SupervisorState::new(MockProcessLauncher::new());
    supervisor.switch("gen-0001", &[daemon("venti", "v1")]).unwrap();
    supervisor.test("gen-0002", &[daemon("venti", "v2")], 10).unwrap();
    assert!(matches!(
        supervisor.test("gen-0003", &[daemon("venti", "v3")], 10).unwrap_err(),
        SupervisorError::TestPending
    ));
    assert!(matches!(
        supervisor.switch("gen-0003", &[daemon("venti", "v3")]).unwrap_err(),
        SupervisorError::TestPending
    ));
}

fn pending_ids(pending: &[SessionPending]) -> Vec<(&str, SessionChange)> {
    pending.iter().map(|entry| (entry.id.as_str(), entry.change)).collect()
}

#[test]
fn rio_is_session_owned_and_never_planned_as_a_process_action() {
    assert!(is_session_owned("rio"));
    assert!(!is_session_owned("beacon.rio"));
    let active = vec![daemon("venti", "v1"), daemon("rio", "r1")];
    let changed = compute_reconcile_plan(&active, &[daemon("venti", "v1"), daemon("rio", "r2")])
        .unwrap();
    assert_eq!(changed.kept, vec!["venti"]);
    assert!(changed.stopped.is_empty() && changed.started.is_empty());
    assert!(changed.reloaded.is_empty());
    assert_eq!(pending_ids(&changed.session_pending), vec![("rio", SessionChange::Changed)]);

    let removed = compute_reconcile_plan(&active, &[daemon("venti", "v1")]).unwrap();
    assert!(removed.stopped.is_empty());
    assert_eq!(pending_ids(&removed.session_pending), vec![("rio", SessionChange::Removed)]);

    let added = compute_reconcile_plan(&[daemon("venti", "v1")], &active).unwrap();
    assert!(added.started.is_empty());
    assert_eq!(pending_ids(&added.session_pending), vec![("rio", SessionChange::Added)]);

    let same = compute_reconcile_plan(&active, &active).unwrap();
    assert_eq!(same.kept, vec!["rio", "venti"]);
    assert!(same.session_pending.is_empty());
}

#[test]
fn seeded_switch_with_only_a_desktop_change_touches_no_process() {
    let gen1 = vec![daemon("venti", "v1"), daemon("discover", "d1"), daemon("rio", "r1")];
    let mut supervisor = SupervisorState::seeded(MockProcessLauncher::new(), "gen-0001", &gen1);
    assert_eq!(supervisor.current_generation(), Some("gen-0001"));
    assert_eq!(supervisor.desired_generation(), Some("gen-0001"));

    let gen2 = vec![daemon("venti", "v1"), daemon("discover", "d1"), daemon("rio", "r2")];
    let report = supervisor.switch("gen-0002", &gen2).unwrap();
    assert_eq!(report.kept, vec!["discover", "venti"]);
    assert!(report.stopped.is_empty() && report.started.is_empty() && report.reloaded.is_empty());
    assert_eq!(pending_ids(&report.session_pending), vec![("rio", SessionChange::Changed)]);
    assert!(supervisor.backend().start_order().is_empty());
    assert!(supervisor.backend().stop_order().is_empty());
    assert!(supervisor.backend().reload_order().is_empty());

    let status = supervisor.status(0);
    assert_eq!(status.desired.as_deref(), Some("gen-0002"));
    assert_eq!(status.current.as_deref(), Some("gen-0002"));
    assert_eq!(status.session_pending.as_deref(), Some("gen-0002"));
    assert!(status.to_string().contains("session=pending(gen-0002)"), "{status}");

    assert!(!supervisor.acknowledge_session("gen-0001"));
    assert!(supervisor.acknowledge_session("gen-0002"));
    assert!(supervisor.status(0).to_string().contains("session=synced"));
}

#[test]
fn tick_never_respawns_a_crashed_session_desktop() {
    let mut supervisor = SupervisorState::new(MockProcessLauncher::new());
    supervisor.switch("gen-0001", &[daemon("venti", "v1"), daemon("rio", "r1")]).unwrap();
    assert!(!supervisor.backend().is_running("rio"));
    supervisor.backend_mut().crash("rio");
    supervisor.backend_mut().crash("venti");
    let outcome = supervisor.tick(1).unwrap();
    assert_eq!(outcome.restarted, vec!["venti"]);
    assert!(!supervisor.backend().start_order().contains(&"rio".to_owned()));
}

#[test]
fn failed_apply_leaves_desired_ahead_of_acknowledged_and_never_starts_rio() {
    let gen1 = vec![daemon("venti", "v1"), daemon("rio", "r1")];
    let mut supervisor = SupervisorState::seeded(MockProcessLauncher::new(), "gen-0001", &gen1);
    supervisor.backend_mut().fail_next_start("beacon.gpu");
    let gen2 = vec![daemon("venti", "v1"), daemon("rio", "r2"), beacon("beacon.gpu", "g1")];
    assert!(supervisor.switch("gen-0002", &gen2).is_err());
    assert_eq!(supervisor.desired_generation(), Some("gen-0002"));
    assert_eq!(supervisor.current_generation(), Some("gen-0001"));
    assert!(!supervisor.backend().start_order().contains(&"rio".to_owned()));
}

#[test]
fn host_launcher_refuses_to_spawn_or_reload_the_session_desktop() {
    let mut launcher = HostProcessLauncher::new(std::env::temp_dir());
    let rio = daemon("rio", "r1");
    assert!(launcher.start(&rio).is_err());
    assert!(launcher.reload(&rio).is_err());
}
