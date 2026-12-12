//! Lead-delay planning, the PI clock-drift loop, the Hermite resampler and
//! the deterministic two- and three-endpoint playback simulations.

use audiomux::ring::{PcmFormat, PcmRing, encode_sample};
use audiomux::sync::{
    AudioSink, ControlAction, DEFAULT_SAFETY_NS, EMERGENCY_PHASE_NS, EndpointLatency, PiController,
    Resampler, SimSink, SyncSession, plan_leads,
};

fn format() -> PcmFormat {
    PcmFormat::new(48_000, 2, 16).unwrap()
}

fn sink(name: &str, rtt_ms: u64, drift_ppb: i32, hw_delay_ms: u64) -> Box<dyn AudioSink> {
    Box::new(
        SimSink::new(name, format(), 9600, rtt_ms * 1_000_000, drift_ppb, hw_delay_ms * 1_000_000)
            .unwrap(),
    )
}

fn block(frames: usize, phase: &mut f64) -> Vec<u8> {
    let format = format();
    let mut bytes = vec![0u8; frames * format.frame_bytes()];
    let step = 2.0 * std::f64::consts::PI * 440.0 / format.sample_rate as f64;
    for frame in 0..frames {
        let sample = (phase.sin() * 0.25 * 8_388_607.0) as i32;
        for channel in 0..2 {
            let at = frame * 4 + channel * 2;
            encode_sample(format, sample, &mut bytes[at..at + 2]);
        }
        *phase = (*phase + step) % (2.0 * std::f64::consts::PI);
    }
    bytes
}

fn play(session: &mut SyncSession, seconds: u64, tick_ms: u64) {
    let tick_ns = tick_ms * 1_000_000;
    let frames = (session.format().sample_rate as u64 * tick_ns / 1_000_000_000) as usize;
    let ticks = seconds * 1000 / tick_ms;
    let settle = 2000 / tick_ms;
    let mut phase = 0.0;
    for tick in 0..ticks {
        if tick == settle {
            session.reset_peak();
        }
        let block = block(frames, &mut phase);
        session.push_source(&block);
        session.tick(tick_ns);
    }
}

fn assert_locked(session: &SyncSession, seconds: u64) {
    for name in session.names() {
        let stat = session.stat_of(name).unwrap();
        let error = session.phase_error_ns(name).unwrap();
        let peak = session.max_phase_error_ns(name).unwrap();
        assert!(peak.abs() < 1_000_000, "{name} after {seconds}s: peak phase error {peak} ns");
        assert!(error.abs() < 1_000_000, "{name} after {seconds}s: phase error {error} ns");
        assert_eq!(stat.cumulative_underruns, 0, "{name}: DMA underruns");
        assert_eq!(session.jitter_underruns(name), Some(0), "{name}: jitter underruns");
        assert!(session.lead_of(name).unwrap().lead_frames > 0);
    }
}

#[test]
fn lead_offsets_align_the_slowest_endpoint() {
    let endpoints = vec![
        EndpointLatency::new("fast", 8_000_000, 2400, 48_000, 4_000_000),
        EndpointLatency::new("slow", 25_000_000, 4800, 48_000, 12_000_000),
    ];
    let plan = plan_leads(&endpoints, DEFAULT_SAFETY_NS);
    assert_eq!(endpoints[1].total_ns(), 124_515_000);
    assert_eq!(plan.target_horizon_ns, 154_515_000);
    assert_eq!(plan.leads.len(), 2);
    for lead in &plan.leads {
        assert_eq!(lead.target_playout_ns, plan.target_horizon_ns);
        assert_eq!(lead.total_latency_ns + lead.lead_ns, plan.target_horizon_ns);
    }
    assert_eq!(plan.leads[0].lead_ns, 96_500_000);
    assert_eq!(plan.leads[0].lead_frames, 4632);
    assert_eq!(plan.leads[1].lead_ns, 30_000_000);
    assert_eq!(plan.leads[1].lead_frames, 1440);
    assert_eq!(plan.leads[1].lead_frames, 30 * 48);
}

#[test]
fn pi_refuses_to_resample_past_the_emergency_threshold() {
    let mut pi = PiController::default();
    assert!(matches!(
        pi.control(EMERGENCY_PHASE_NS + 1, 10_000_000),
        ControlAction::Realign { .. }
    ));
    match pi.control(1_000_000, 10_000_000) {
        ControlAction::Resample { ratio } => {
            assert!((ratio - (1.0 + 0.00005)).abs() < 3e-6, "ratio {ratio}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_pi_loop_converges_on_constant_crystal_drift() {
    for drift_ppm in [35.0f64, -40.0] {
        let mut pi = PiController::default();
        let drift = drift_ppm / 1_000_000.0;
        let mut level_s = 0.0f64;
        let mut peak_s = 0.0f64;
        for _ in 0..6000 {
            let error_ns = (-level_s * 1_000_000_000.0) as i64;
            let correction = pi.update(error_ns, 10_000_000);
            level_s += (correction - drift) * 0.01;
            peak_s = peak_s.max(level_s.abs());
        }
        assert!(peak_s < 1e-3, "drift {drift_ppm}: peak {peak_s}");
        assert!(level_s.abs() < 1e-3, "drift {drift_ppm}: final level {level_s}");
        assert!(
            (pi.drift_ppb() as f64 - drift_ppm * 1000.0).abs() < 20_000.0,
            "drift {drift_ppm}: estimate {} ppb",
            pi.drift_ppb()
        );
    }
}

#[test]
fn two_endpoints_lock_with_opposite_crystal_skew_and_asymmetric_latency() {
    let mut session = SyncSession::new(
        format(),
        vec![sink("desk", 8, 35, 4), sink("kitchen", 25, -40, 12)],
        DEFAULT_SAFETY_NS,
    )
    .unwrap();
    assert_eq!(session.names(), vec!["desk", "kitchen"]);
    let desk = session.lead_of("desk").unwrap().clone();
    let kitchen = session.lead_of("kitchen").unwrap().clone();
    assert!(desk.lead_ns > kitchen.lead_ns);
    assert_eq!(desk.total_latency_ns + desk.lead_ns, kitchen.total_latency_ns + kitchen.lead_ns);
    play(&mut session, 60, 10);
    assert_locked(&session, 60);
    assert_eq!(session.realignments("desk"), Some(0));
    assert_eq!(session.realignments("kitchen"), Some(0));
}

#[test]
fn three_endpoints_lock_with_heterogeneous_hardware_delays() {
    let mut session = SyncSession::new(
        format(),
        vec![sink("livingroom", 8, 35, 12), sink("desk", 25, -40, 4), sink("kitchen", 12, 12, 28)],
        DEFAULT_SAFETY_NS,
    )
    .unwrap();
    for name in session.names() {
        assert!(session.lead_of(name).unwrap().lead_frames >= 30 * 48);
    }
    play(&mut session, 60, 10);
    assert_locked(&session, 60);
}

#[test]
fn hermite_reconstruction_is_smooth_at_a_few_parts_per_million() {
    let mono = PcmFormat::new(48_000, 1, 24).unwrap();
    let mut ring = PcmRing::new(mono, 5000).unwrap();
    for frame in 0..4810 {
        let value =
            (2.0 * std::f64::consts::PI * 440.0 * frame as f64 / 48_000.0).sin() * 4_000_000.0;
        ring.push_frame(&[value as i32]);
    }
    let mut resampler = Resampler::new(1);
    resampler.set_ratio(1.000035);
    assert_eq!(resampler.ratio(), 1.000035);
    let mut previous: Option<i32> = None;
    let mut peak_step = 0i32;
    for _ in 0..4800 {
        let mut frame = [0i32; 6];
        assert!(resampler.next_frame(&mut ring, &mut frame));
        if let Some(last) = previous {
            peak_step = peak_step.max((frame[0] - last).abs());
        }
        previous = Some(frame[0]);
    }
    assert_eq!(resampler.produced(), 4800);
    assert!(peak_step < 1_000_000, "step {peak_step}");
}

#[test]
fn the_ratio_controls_how_much_input_the_resampler_consumes() {
    let mono = PcmFormat::new(48_000, 1, 24).unwrap();
    let source = 20_000;
    let mut ring = PcmRing::new(mono, source + 16).unwrap();
    for frame in 0..source {
        ring.push_frame(&[(frame as i32 % 1000) * 1000]);
    }
    let mut resampler = Resampler::new(1);
    resampler.set_ratio(1.0);
    let mut frame = [0i32; 6];
    for _ in 0..10_000 {
        assert!(resampler.next_frame(&mut ring, &mut frame));
    }
    let consumed = source - ring.available();
    assert!((9995..=10_012).contains(&consumed), "ratio 1.0 consumed {consumed}");

    let mut ring = PcmRing::new(mono, source + 16).unwrap();
    for frame in 0..source {
        ring.push_frame(&[(frame as i32 % 1000) * 1000]);
    }
    let mut resampler = Resampler::new(1);
    resampler.set_ratio(1.05);
    for _ in 0..10_000 {
        assert!(resampler.next_frame(&mut ring, &mut frame));
    }
    let consumed = source - ring.available();
    assert!((10_490..=10_520).contains(&consumed), "ratio 1.05 consumed {consumed}");
}

#[test]
fn a_new_endpoint_can_join_a_running_session() {
    let mut session =
        SyncSession::new(format(), vec![sink("a", 8, 35, 4)], DEFAULT_SAFETY_NS).unwrap();
    play(&mut session, 1, 10);
    session.add_sink(sink("b", 25, -40, 12)).unwrap();
    assert_eq!(session.names(), vec!["a", "b"]);
    assert!(session.add_sink(sink("a", 0, 0, 0)).is_err());
    play(&mut session, 10, 10);
    assert_locked(&session, 10);
    assert!(session.remove_sink("b"));
    assert!(!session.remove_sink("b"));
    assert_eq!(session.names(), vec!["a"]);
}
