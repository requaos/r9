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

// ---- the resident supervisor: one control line in, one reply out ----

use std::collections::BTreeMap;

use r9_rebuild::supervisor::{
    DEFAULT_WATCHDOG_SECS, ResidentSystem, clamp_watchdog_secs, handle_ctl_command, maintenance,
    rpc_over, run_supervisor_event_loop,
};

/// The generations on disk, `/cfg/r9/current` and the `/bin` binding, as lists.
#[derive(Default)]
struct FakeSystem {
    generations: BTreeMap<&'static str, Vec<UnitSpec>>,
    current: Vec<String>,
    binds: Vec<(Option<String>, String)>,
    refuse_bind_to: Option<String>,
}

impl ResidentSystem for FakeSystem {
    fn units(&self, gen_id: &str) -> Result<Vec<UnitSpec>, SupervisorError> {
        self.generations.get(gen_id).cloned().ok_or_else(|| {
            SupervisorError::GenerationUnavailable {
                gen_id: gen_id.to_owned(),
                message: "no service.manifest".to_owned(),
            }
        })
    }

    fn set_current(&mut self, gen_id: &str) -> Result<(), SupervisorError> {
        self.current.push(gen_id.to_owned());
        Ok(())
    }

    fn bind_generation(&mut self, from: Option<&str>, to: &str) -> Result<(), SupervisorError> {
        if self.refuse_bind_to.as_deref() == Some(to) {
            return Err(SupervisorError::BindFailed {
                gen_id: to.to_owned(),
                message: "bind refused".to_owned(),
            });
        }
        self.binds.push((from.map(str::to_owned), to.to_owned()));
        Ok(())
    }
}

fn units(specs: &[(&str, UnitKind, &str)]) -> Vec<UnitSpec> {
    specs.iter().map(|(id, kind, hash)| unit(id, *kind, hash)).collect()
}

/// A resident that activated gen-0001: venti and exportfs.cpu (stateful),
/// discover and its beacon.
fn booted() -> (SupervisorState<MockProcessLauncher>, FakeSystem) {
    let gen1 = units(&[
        ("venti", UnitKind::Daemon, "v1"),
        ("exportfs.cpu", UnitKind::Daemon, "e1"),
        ("discover", UnitKind::Daemon, "d1"),
        ("beacon.discover", UnitKind::Beacon, "b1"),
    ]);
    let gen2 = units(&[
        ("venti", UnitKind::Daemon, "v1"),
        ("exportfs.cpu", UnitKind::Daemon, "e1"),
        ("discover", UnitKind::Daemon, "d2"),
        ("beacon.discover", UnitKind::Beacon, "b2"),
    ]);
    let gen3 = units(&[
        ("venti", UnitKind::Daemon, "v1"),
        ("exportfs.cpu", UnitKind::Daemon, "e2"),
        ("discover", UnitKind::Daemon, "d2"),
    ]);
    let system = FakeSystem {
        generations: BTreeMap::from([
            ("gen-0001", gen1.clone()),
            ("gen-0002", gen2),
            ("gen-0003", gen3),
        ]),
        ..Default::default()
    };
    let mut state = SupervisorState::new(MockProcessLauncher::new());
    state.switch("gen-0001", &gen1).unwrap();
    (state, system)
}

/// How many times the unit has been started.
fn starts(state: &SupervisorState<MockProcessLauncher>, id: &str) -> usize {
    state.backend().start_order().iter().filter(|started| started.as_str() == id).count()
}

#[test]
fn ctl_switch_keeps_stateful_units_running_and_moves_the_binding() {
    let (mut state, mut system) = booted();
    let (venti, exportfs) = (starts(&state, "venti"), starts(&state, "exportfs.cpu"));
    let reply = handle_ctl_command(&mut state, &mut system, "SWITCH gen-0002", 0);
    assert_eq!(reply, "OK gen=gen-0002 kept=2 stopped=2 reloaded=0 started=2 session_pending=0");
    // venti and exportfs.cpu were neither stopped, restarted nor reloaded: they keep their pids.
    assert_eq!((starts(&state, "venti"), starts(&state, "exportfs.cpu")), (venti, exportfs));
    assert!(
        !state
            .backend()
            .stop_order()
            .iter()
            .any(|id| id.as_str() == "venti" || id.as_str() == "exportfs.cpu")
    );
    assert!(state.backend().reload_order().is_empty());
    assert_eq!(state.backend().stop_order(), &["beacon.discover", "discover"]);
    assert!(state.status(0).to_string().contains("state=stable"));
    assert_eq!(system.binds, vec![(Some("gen-0001".to_owned()), "gen-0002".to_owned())]);
    assert_eq!(system.current, vec!["gen-0002"]);

    // gen-0003 changes exportfs.cpu (reloaded in place) and drops the beacon.
    let reply = handle_ctl_command(&mut state, &mut system, "SWITCH gen-0003", 0);
    assert_eq!(reply, "OK gen=gen-0003 kept=2 stopped=1 reloaded=1 started=0 session_pending=0");
    assert_eq!(state.backend().reload_order(), &["exportfs.cpu"]);
    assert_eq!(system.binds.last(), Some(&(Some("gen-0002".to_owned()), "gen-0003".to_owned())));
}

#[test]
fn ctl_switch_to_the_running_generation_moves_nothing_but_the_pointer() {
    let (mut state, mut system) = booted();
    let starts = state.backend().start_order().len();
    let reply = handle_ctl_command(&mut state, &mut system, "SWITCH gen-0001", 0);
    assert_eq!(reply, "OK gen=gen-0001 kept=4 stopped=0 reloaded=0 started=0 session_pending=0");
    assert!(system.binds.is_empty());
    assert_eq!(system.current, vec!["gen-0001"]);
    assert_eq!(state.backend().start_order().len(), starts);
    assert!(state.backend().stop_order().is_empty());
}

#[test]
fn ctl_test_reverts_by_the_watchdog_unless_confirmed() {
    let (mut state, mut system) = booted();
    let reply = handle_ctl_command(&mut state, &mut system, "TEST gen-0002 10", 5);
    assert_eq!(
        reply,
        "OK gen=gen-0002 kept=2 stopped=2 reloaded=0 started=2 session_pending=0 \
         watchdog=10s revert_to=gen-0001"
    );
    // A test stages: the pointer does not move.
    assert!(system.current.is_empty());
    assert_eq!(system.binds, vec![(Some("gen-0001".to_owned()), "gen-0002".to_owned())]);

    let before = maintenance(&mut state, &mut system, 14).unwrap();
    assert!(before.rolled_back.is_none());
    let at_deadline = maintenance(&mut state, &mut system, 15).unwrap();
    assert_eq!(at_deadline.rolled_back, Some(("gen-0002".to_owned(), "gen-0001".to_owned())));
    assert_eq!(state.current_generation(), Some("gen-0001"));
    assert!(state.pending_test().is_none());
    assert_eq!(system.binds.last(), Some(&(Some("gen-0002".to_owned()), "gen-0001".to_owned())));
    assert_eq!(system.current, vec!["gen-0001"]);
    assert!(state.backend().is_running("discover"));

    let (mut state, mut system) = booted();
    handle_ctl_command(&mut state, &mut system, "TEST gen-0002 10", 0);
    assert_eq!(
        handle_ctl_command(&mut state, &mut system, "CONFIRM", 3),
        "OK confirmed gen=gen-0002"
    );
    assert_eq!(system.current, vec!["gen-0002"]);
    assert!(maintenance(&mut state, &mut system, 1000).unwrap().rolled_back.is_none());
    assert_eq!(state.current_generation(), Some("gen-0002"));
    assert_eq!(
        handle_ctl_command(&mut state, &mut system, "CONFIRM", 4),
        "OK no-pending-watchdog gen=gen-0002"
    );
    assert_eq!(system.current, vec!["gen-0002"]);
}

#[test]
fn the_watchdog_is_clamped_and_one_test_at_a_time() {
    assert_eq!(
        (clamp_watchdog_secs(0), clamp_watchdog_secs(10), clamp_watchdog_secs(99_999)),
        (5, 10, 3600)
    );
    assert_eq!(DEFAULT_WATCHDOG_SECS, 120);
    let (mut state, mut system) = booted();
    let reply = handle_ctl_command(&mut state, &mut system, "TEST gen-0002 0", 0);
    assert!(reply.ends_with("watchdog=5s revert_to=gen-0001"), "{reply}");
    for line in ["TEST gen-0003 30", "SWITCH gen-0003"] {
        let reply = handle_ctl_command(&mut state, &mut system, line, 1);
        assert_eq!(reply, "ERR a test watchdog is already pending", "{line}");
    }
}

#[test]
fn ctl_refusals_are_err_replies_that_change_nothing() {
    let (mut state, mut system) = booted();
    for line in [
        "",
        "FROB gen-0002",
        "SWITCH",
        "TEST gen-0002",
        "TEST gen-0002 soon",
        "CONFIRM now",
        "STATUS extra",
    ] {
        let reply = handle_ctl_command(&mut state, &mut system, line, 0);
        assert!(reply.starts_with("ERR "), "{line:?}: {reply}");
    }
    assert_eq!(
        handle_ctl_command(&mut state, &mut system, "FROB gen-0002", 0),
        "ERR invalid command 'FROB gen-0002': unknown supervisor command 'FROB'"
    );
    let missing = handle_ctl_command(&mut state, &mut system, "SWITCH gen-0009", 0);
    assert!(missing.starts_with("ERR generation 'gen-0009': "), "{missing}");
    assert!(system.binds.is_empty() && system.current.is_empty());
    assert_eq!(state.current_generation(), Some("gen-0001"));
}

#[test]
fn a_failed_reconcile_or_a_failed_binding_leaves_the_running_generation_in_place() {
    let (mut state, mut system) = booted();
    state.backend_mut().fail_next_start("discover");
    let reply = handle_ctl_command(&mut state, &mut system, "SWITCH gen-0002", 0);
    assert!(
        reply.starts_with("ERR reconciliation failed: failed to start unit 'discover': "),
        "{reply}"
    );
    // The binaries go back under the units that were restored.
    assert_eq!(
        system.binds,
        vec![
            (Some("gen-0001".to_owned()), "gen-0002".to_owned()),
            (Some("gen-0002".to_owned()), "gen-0001".to_owned())
        ]
    );
    assert!(system.current.is_empty());
    assert_eq!(state.current_generation(), Some("gen-0001"));
    assert!(
        state.backend().is_running("discover") && state.backend().is_running("beacon.discover")
    );

    let (mut state, mut system) = booted();
    system.refuse_bind_to = Some("gen-0002".to_owned());
    let reply = handle_ctl_command(&mut state, &mut system, "SWITCH gen-0002", 0);
    assert_eq!(reply, "ERR cannot bind the binaries of generation 'gen-0002': bind refused");
    assert!(state.backend().stop_order().is_empty());
    assert!(system.current.is_empty());
}

/// Task 1's restart count: each time a tick respawns a unit it counts one
/// more; a plan that starts the unit again counts from nothing, and one
/// that keeps it running leaves what there is.
#[test]
fn each_respawn_of_a_crashed_unit_is_counted_until_a_plan_starts_it_again() {
    let mut supervisor = SupervisorState::new(MockProcessLauncher::new());
    supervisor.switch("gen-0001", &[daemon("crlsync", "c1")]).unwrap();
    assert_eq!(supervisor.restart_count("crlsync"), 0, "a plan's start is no restart");
    assert_eq!(supervisor.restart_count("discover"), 0, "a unit it does not hold");

    supervisor.backend_mut().crash("crlsync");
    assert_eq!(supervisor.tick(10).unwrap().restarted, vec!["crlsync"]);
    assert_eq!(supervisor.restart_count("crlsync"), 1);
    // Well after the first: whatever a restart waits for has passed.
    supervisor.backend_mut().crash("crlsync");
    assert_eq!(supervisor.tick(1000).unwrap().restarted, vec!["crlsync"]);
    assert_eq!(supervisor.restart_count("crlsync"), 2);

    // Kept by the next generation's plan: the count stays.
    supervisor.switch("gen-0002", &[daemon("crlsync", "c1")]).unwrap();
    assert_eq!(supervisor.restart_count("crlsync"), 2);
    // Changed: the plan starts it again, from nothing.
    supervisor.switch("gen-0003", &[daemon("crlsync", "c2")]).unwrap();
    assert_eq!(supervisor.restart_count("crlsync"), 0);
}

#[test]
fn a_unit_that_falls_over_at_once_waits_out_the_backoff_between_restarts() {
    let mut supervisor = SupervisorState::new(MockProcessLauncher::new());
    supervisor.set_clock(100);
    supervisor.switch("gen-0001", &[daemon("crlsync", "c1")]).unwrap();

    supervisor.backend_mut().crash("crlsync");
    assert!(supervisor.tick(101).unwrap().restarted.is_empty(), "not on the next tick");
    assert!(
        supervisor
            .tick(100 + r9_rebuild::supervisor::RESTART_BACKOFF_SECS - 1)
            .unwrap()
            .restarted
            .is_empty()
    );
    assert_eq!(
        supervisor.tick(100 + r9_rebuild::supervisor::RESTART_BACKOFF_SECS).unwrap().restarted,
        vec!["crlsync"]
    );
    assert!(supervisor.backend().is_running("crlsync"));

    // The restart is a start: the next one waits from there.
    supervisor.backend_mut().crash("crlsync");
    assert!(supervisor.tick(131).unwrap().restarted.is_empty(), "one second after its restart");
    assert_eq!(
        supervisor
            .tick(
                100 + r9_rebuild::supervisor::RESTART_BACKOFF_SECS
                    + r9_rebuild::supervisor::RESTART_BACKOFF_SECS
            )
            .unwrap()
            .restarted,
        vec!["crlsync"]
    );
}

#[test]
fn a_unit_that_ran_a_while_and_crashed_is_restarted_on_the_next_tick() {
    let mut supervisor = SupervisorState::new(MockProcessLauncher::new());
    supervisor.set_clock(100);
    supervisor.switch("gen-0001", &[daemon("discover", "d1")]).unwrap();
    supervisor.backend_mut().crash("discover");
    assert_eq!(
        supervisor.tick(100 + r9_rebuild::supervisor::RESTART_BACKOFF_SECS).unwrap().restarted,
        vec!["discover"]
    );
}

#[test]
fn a_command_carries_the_resident_clock_to_the_units_it_starts() {
    let (mut state, mut system) = booted();
    let reply = handle_ctl_command(&mut state, &mut system, "SWITCH gen-0002", 500);
    assert!(reply.starts_with("OK "), "{reply}");
    assert!(
        state.backend().start_order().contains(&"discover".to_owned()),
        "gen-0002 started discover afresh"
    );
    state.backend_mut().crash("discover");
    let backoff = r9_rebuild::supervisor::RESTART_BACKOFF_SECS;
    assert!(state.tick(500 + backoff - 1).unwrap().restarted.is_empty(), "not before the backoff");
    assert_eq!(state.tick(500 + backoff).unwrap().restarted, vec!["discover"]);
}

#[test]
fn maintenance_restarts_a_crashed_unit_on_its_tick() {
    let (mut state, mut system) = booted();
    state.backend_mut().crash("discover");
    let outcome = maintenance(&mut state, &mut system, 1).unwrap();
    assert_eq!(outcome.restarted, vec!["discover"]);
    assert!(outcome.rolled_back.is_none());
    assert!(state.backend().is_running("discover"));
}

#[cfg(unix)]
#[test]
fn the_event_loop_answers_each_line_and_ends_on_quit() {
    use std::io::BufReader;
    use std::os::unix::net::UnixStream;

    let (state, system) = booted();
    let (server, mut client) = UnixStream::pair().unwrap();
    let writer = server.try_clone().unwrap();
    let serving =
        std::thread::spawn(move || run_supervisor_event_loop(state, system, server, writer));
    let mut replies = BufReader::new(client.try_clone().unwrap());

    assert_eq!(
        rpc_over("STATUS", &mut client, &mut replies).unwrap(),
        "gen=gen-0001 desired=gen-0001 previous=- state=stable session=synced \
         units=beacon.discover,discover,exportfs.cpu,venti"
    );
    assert_eq!(
        rpc_over("SWITCH gen-0002", &mut client, &mut replies).unwrap(),
        "gen=gen-0002 kept=2 stopped=2 reloaded=0 started=2 session_pending=0"
    );
    let refused = rpc_over("WHAT", &mut client, &mut replies).unwrap_err();
    assert!(refused.starts_with("invalid command 'WHAT': unknown supervisor command"), "{refused}");
    assert_eq!(rpc_over("QUIT", &mut client, &mut replies).unwrap(), "bye gen=gen-0002");
    serving.join().unwrap().unwrap();
}
