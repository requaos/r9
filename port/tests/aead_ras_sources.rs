//! P3 RAS producer hook pins (spec §6.1, plan P3.6).
//!
//! The pure transition trackers are exercised deterministically for field
//! values, ordering, severity, absent ETA/pid/proc_gen rules and the
//! no-event healthy/repeat paths.

use port::devgpu::{GpuFaultRas, NativeV3dStats};
use port::mesh::{LinkRasTracker, MESH_RAS_SOURCE_NODE_ID};
use port::proc_mig::{
    MigrationRas, PROC_MIG_RAS_SOURCE_NODE_ID, migration_ras_abort, migration_ras_begin,
};
use port::ras::{RasEvent, RasEventKind, RasSeverity};
use port::union::{UnionRasTracker, layer_ras_id};

fn assert_wire_round_trip(event: &RasEvent) {
    let encoded = event.encode();
    assert_eq!(RasEvent::decode(&encoded), Ok(*event));
}

fn assert_non_process_event(event: &RasEvent, source: [u8; 16], seq: u64, affected_id: u32) {
    assert_eq!(event.source_node_id, source);
    assert_eq!(event.event_seq, seq);
    assert_eq!(event.affected_id, affected_id);
    assert_eq!(event.timestamp_ns, 0);
    assert_eq!(event.eta_ns, u64::MAX);
    assert_eq!(event.pid, u32::MAX);
    assert_eq!(event.proc_gen, 0);
    assert_wire_round_trip(event);
}

#[test]
fn mesh_link_degradation_emits_only_on_down_transitions() {
    let source = MESH_RAS_SOURCE_NODE_ID;
    let mut tracker = LinkRasTracker::new(source);
    assert!(tracker.note_transition(11, true, true).is_none(), "healthy transition is silent");
    assert!(tracker.note_transition(11, true, false).is_none());
    assert!(tracker.note_transition(11, false, false).is_none(), "repeat down is silent");

    let degraded = tracker.note_transition(11, false, true).expect("down transition event");
    assert_eq!(degraded.event_kind, RasEventKind::LinkDegraded);
    assert_eq!(degraded.severity, RasSeverity::Warning);
    assert_non_process_event(&degraded, source, 1, 11);
    assert!(tracker.note_transition(11, false, false).is_none(), "repeat down is suppressed");
    assert!(tracker.note_transition(11, true, true).is_none());

    let second = tracker.note_transition(12, false, true).expect("second link transition");
    assert_eq!(second.event_seq, 2);
    assert_eq_seq_order(&degraded, &second);
}

fn assert_eq_seq_order(first: &RasEvent, second: &RasEvent) {
    assert!(second.event_seq > first.event_seq, "sequence is monotonic per source boot");
}

#[test]
fn union_degradation_emits_once_per_transition_with_stable_layer_id() {
    let source = [0x33; 16];
    let mut tracker = UnionRasTracker::new(source, 1);
    let layer_id = layer_ras_id(b"remote");
    assert_eq!(layer_id, layer_ras_id(b"remote"));
    assert_ne!(layer_id, layer_ras_id(b"local"));
    assert!(tracker.note_degraded(layer_id, false).is_none());

    let event = tracker.note_degraded(layer_id, true).expect("degradation transition");
    assert_eq!(event.event_kind, RasEventKind::LinkDegraded);
    assert_eq!(event.severity, RasSeverity::Warning);
    assert_non_process_event(&event, source, 1, layer_id);
    assert!(tracker.note_degraded(layer_id, false).is_none(), "repeat timeout emits nothing");

    let layer = port::union::UnionLayer::new(b"remote", 3, false, true);
    assert!(!layer.is_degraded());
    layer.mark_degraded();
    assert!(layer.is_degraded());
    layer.mark_healthy();
    assert!(!layer.is_degraded());
    layer.mark_degraded();
    assert!(layer.is_degraded(), "recovery re-arms a later degradation");
}

#[test]
fn gpu_fault_counter_thresholds_emit_sticky_events() {
    let source = [0x55; 16];
    let mut monitor = GpuFaultRas::new(source, 0x24, 2, 4);
    let mut stats = NativeV3dStats::default();
    assert!(monitor.observe(&stats).is_none(), "healthy GPU emits nothing");
    stats.faults = 1;
    assert!(monitor.observe(&stats).is_none(), "below warning threshold");

    stats.faults = 2;
    let warning = monitor.observe(&stats).expect("warning threshold crossing");
    assert_eq!(warning.event_kind, RasEventKind::CorrectableMemory);
    assert_eq!(warning.severity, RasSeverity::Warning);
    assert_non_process_event(&warning, source, 1, 0x24);
    assert!(monitor.observe(&stats).is_none(), "repeat poll emits nothing");
    stats.faults = 3;
    assert!(monitor.observe(&stats).is_none(), "same severity level emits nothing");

    stats.faults = 4;
    let critical = monitor.observe(&stats).expect("critical threshold crossing");
    assert_eq!(critical.severity, RasSeverity::Critical);
    assert_eq!(critical.event_seq, 2);
    stats.faults = 9;
    assert!(monitor.observe(&stats).is_none(), "sticky critical does not spam");

    stats.faults = 0;
    assert!(monitor.observe(&stats).is_none(), "counter reset re-arms silently");
    stats.faults = 2;
    let again = monitor.observe(&stats).expect("re-armed warning");
    assert_eq!(again.severity, RasSeverity::Warning);
    assert_eq!(again.event_seq, 3);

    // recover_failed escalates to critical even below the fault threshold.
    let mut recover = GpuFaultRas::new(source, 0x24, 8, 16);
    let mut stats = NativeV3dStats { recover_failed: 1, ..NativeV3dStats::default() };
    let event = recover.observe(&stats).expect("recover_failed critical");
    assert_eq!(event.severity, RasSeverity::Critical);
    assert_eq!(event.event_kind, RasEventKind::CorrectableMemory);
    assert!(recover.observe(&stats).is_none());
    stats.recover_failed = 0;
    assert!(recover.observe(&stats).is_none());
}

#[test]
fn task_migration_begin_commit_abort_events_are_ordered_and_process_specific() {
    let source = PROC_MIG_RAS_SOURCE_NODE_ID;
    let mut tracker = MigrationRas::new(source);
    assert!(tracker.commit(41, 3).is_none(), "commit without begin is silent");
    assert!(tracker.abort(41, 3).is_none(), "abort without begin is silent");

    let begin = tracker.begin(41, 3).expect("begin event");
    assert_eq!(begin.event_kind, RasEventKind::TaskMigration);
    assert_eq!(begin.severity, RasSeverity::Info);
    assert_eq!(begin.source_node_id, source);
    assert_eq!(begin.event_seq, 1);
    assert_eq!(begin.affected_id, 41);
    assert_eq!(begin.pid, 41);
    assert_eq!(begin.proc_gen, 3);
    assert_eq!(begin.timestamp_ns, 0);
    assert_eq!(begin.eta_ns, u64::MAX);
    assert_wire_round_trip(&begin);
    assert!(tracker.begin(41, 3).is_none(), "duplicate begin is suppressed");

    let commit = tracker.commit(41, 3).expect("commit event");
    assert_eq!(commit.severity, RasSeverity::Info);
    assert_eq!(commit.event_seq, 2);
    assert_eq!((commit.pid, commit.proc_gen), (41, 3));
    assert!(tracker.commit(41, 3).is_none(), "commit retires the migration");
    assert!(tracker.abort(41, 3).is_none(), "abort after commit is silent");

    let begin2 = tracker.begin(42, 9).expect("second begin");
    assert_eq!(begin2.event_seq, 3);
    let abort = tracker.abort(42, 9).expect("abort event");
    assert_eq!(abort.severity, RasSeverity::Warning);
    assert_eq!(abort.event_seq, 4);
    assert_eq!((abort.pid, abort.proc_gen), (42, 9));
    assert_wire_round_trip(&abort);

    // The production hooks publish through the shared tracker/publisher.
    let pid = 60001;
    let hook_begin = migration_ras_begin(pid, 5).expect("hook begin");
    assert_eq!(hook_begin.pid, pid);
    assert!(migration_ras_begin(pid, 5).is_none());
    assert!(migration_ras_abort(pid, 5).is_some());
    assert!(migration_ras_abort(pid, 5).is_none());
}
