//! Multi-endpoint synchronization: initial lead-delay alignment, the
//! elastic jitter ring, a Hermite fractional resampler and the PI
//! clock-drift controller (`docs/r9-network-audio.md` §4–§5).
//!
//! The controller's error is the distance between the target DMA level
//! and the level the endpoint reports, in nanoseconds. Its output is a
//! fractional rate correction: positive speeds the endpoint up, negative
//! slows it down. The endpoint's own measured `clock_drift_ppb` is applied
//! as a feed-forward term, so the PI loop only removes the residual and
//! the buffer never has to absorb the whole crystal skew.

use std::collections::VecDeque;

use crate::ring::{MAX_CHANNELS, MAX_SAMPLE, MIN_SAMPLE, PcmFormat, PcmRing};
use crate::stat::AudioStatRecord;

/// The 9P2000 wire layer's processing allowance (`D_proto`), 15 µs.
pub const PROTO_OVERHEAD_NS: u64 = 15_000;

/// The default jitter cushion beyond the slowest endpoint, 30 ms.
pub const DEFAULT_SAFETY_NS: u64 = 30_000_000;

/// Above this measured phase error, resampling stops and the stream is
/// realigned by dropping or inserting frames.
pub const EMERGENCY_PHASE_NS: i64 = 25_000_000;

/// The PI loop's proportional gain, per second of phase error.
pub const KP: f64 = 0.05;

/// The PI loop's integral gain, per second squared.
pub const KI: f64 = 0.002;

/// The most the controller will stretch or squeeze the clock: 2000 ppm.
pub const MAX_CORRECTION: f64 = 0.002;

/// A frame count rounded up from a duration.
fn frames_for(ns: u64, rate: u32) -> u64 {
    (ns.saturating_mul(rate as u64)).div_ceil(1_000_000_000)
}

/// One endpoint's measured latency, the input to lead planning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndpointLatency {
    /// The endpoint's name in the namespace.
    pub name: String,
    /// The 9P round-trip time, in nanoseconds.
    pub rtt_ns: u64,
    /// Frames sitting in the endpoint's DMA ring now.
    pub buffered_frames: u32,
    /// The endpoint's sample rate.
    pub sample_rate: u32,
    /// The beacon's `delay_hw` attribute.
    pub hw_delay_ns: u64,
}

impl EndpointLatency {
    /// A measured endpoint.
    pub fn new(
        name: impl Into<String>,
        rtt_ns: u64,
        buffered_frames: u32,
        sample_rate: u32,
        hw_delay_ns: u64,
    ) -> Self {
        EndpointLatency { name: name.into(), rtt_ns, buffered_frames, sample_rate, hw_delay_ns }
    }

    /// `D_dma`: the queued frames' duration.
    pub fn dma_ns(&self) -> u64 {
        if self.sample_rate == 0 {
            return 0;
        }
        self.buffered_frames as u64 * 1_000_000_000 / self.sample_rate as u64
    }

    /// `L_i`: network, protocol, DMA and DAC delay together.
    pub fn total_ns(&self) -> u64 {
        self.rtt_ns / 2 + PROTO_OVERHEAD_NS + self.dma_ns() + self.hw_delay_ns
    }
}

/// Where one endpoint must start in the master stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndpointLead {
    /// The endpoint's name.
    pub name: String,
    /// `L_i`, the endpoint's total latency.
    pub total_latency_ns: u64,
    /// The absolute horizon every endpoint is aligned to.
    pub target_playout_ns: u64,
    /// `O_i = L_target - L_i`.
    pub lead_ns: u64,
    /// `O_i` in the endpoint's frames, rounded up.
    pub lead_frames: u64,
}

/// The alignment computed over a whole set of endpoints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeadPlan {
    /// `L_target`: the slowest endpoint plus the safety cushion.
    pub target_horizon_ns: u64,
    /// One entry per endpoint, in the order given.
    pub leads: Vec<EndpointLead>,
}

/// Compute `L_target` and each endpoint's initial silence lead.
pub fn plan_leads(endpoints: &[EndpointLatency], safety_ns: u64) -> LeadPlan {
    let slowest = endpoints.iter().map(EndpointLatency::total_ns).max().unwrap_or(0);
    let target_horizon_ns = slowest.saturating_add(safety_ns);
    let leads = endpoints
        .iter()
        .map(|endpoint| {
            let total_latency_ns = endpoint.total_ns();
            let lead_ns = target_horizon_ns.saturating_sub(total_latency_ns);
            EndpointLead {
                name: endpoint.name.clone(),
                total_latency_ns,
                target_playout_ns: target_horizon_ns,
                lead_ns,
                lead_frames: frames_for(lead_ns, endpoint.sample_rate),
            }
        })
        .collect();
    LeadPlan { target_horizon_ns, leads }
}

/// What the controller asks for at one sampling epoch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ControlAction {
    /// Keep resampling at the controller's ratio.
    Resample { ratio: f64 },
    /// The error is past [`EMERGENCY_PHASE_NS`]: drop or insert frames.
    Realign { error_ns: i64 },
}

/// A discrete proportional-integral controller for one endpoint's clock.
#[derive(Clone, Copy, Debug)]
pub struct PiController {
    kp: f64,
    ki: f64,
    integral: f64,
    correction: f64,
    last_error_ns: i64,
}

impl Default for PiController {
    fn default() -> Self {
        PiController { kp: KP, ki: KI, integral: 0.0, correction: 0.0, last_error_ns: 0 }
    }
}

impl PiController {
    /// A controller with the specified gains.
    pub fn new(kp: f64, ki: f64) -> Self {
        PiController { kp, ki, ..PiController::default() }
    }

    /// Forget the accumulated error.
    pub fn reset(&mut self) {
        self.integral = 0.0;
        self.correction = 0.0;
        self.last_error_ns = 0;
    }

    /// One epoch: `error_ns` is target minus measured level over `dt_ns`.
    /// The answer is the rate correction `u`, clamped to
    /// ±[`MAX_CORRECTION`].
    pub fn update(&mut self, error_ns: i64, dt_ns: u64) -> f64 {
        let error_s = error_ns as f64 / 1_000_000_000.0;
        let dt_s = dt_ns as f64 / 1_000_000_000.0;
        self.integral += error_s * dt_s;
        let windup = MAX_CORRECTION / self.ki.max(f64::MIN_POSITIVE);
        self.integral = self.integral.clamp(-windup, windup);
        let correction =
            (self.kp * error_s + self.ki * self.integral).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        self.correction = correction;
        self.last_error_ns = error_ns;
        correction
    }

    /// The epoch's action: resample, or realign past the emergency point.
    pub fn control(&mut self, error_ns: i64, dt_ns: u64) -> ControlAction {
        if error_ns.abs() > EMERGENCY_PHASE_NS {
            self.integral = 0.0;
            self.correction = 0.0;
            self.last_error_ns = error_ns;
            return ControlAction::Realign { error_ns };
        }
        let correction = self.update(error_ns, dt_ns);
        ControlAction::Resample { ratio: 1.0 + correction }
    }

    /// The last rate correction, in fractional units.
    pub fn correction(&self) -> f64 {
        self.correction
    }

    /// The last rate correction as parts per billion.
    pub fn drift_ppb(&self) -> i32 {
        (self.correction * 1_000_000_000.0).round() as i32
    }

    /// The last measured error.
    pub fn last_error_ns(&self) -> i64 {
        self.last_error_ns
    }

    /// The accumulated error term.
    pub fn integral(&self) -> f64 {
        self.integral
    }
}

/// A short linear gain ramp used to resume after a realignment: the
/// stream comes back from silence over a few frames instead of at full
/// amplitude.
#[derive(Clone, Copy, Debug)]
pub struct MicroFade {
    gain: f64,
    step: f64,
}

impl MicroFade {
    /// A fade that ramps from zero to unity over `frames`.
    pub fn new(frames: u32) -> Self {
        MicroFade { gain: 1.0, step: 1.0 / frames.max(1) as f64 }
    }

    /// Start again from silence.
    pub fn silence(&mut self) {
        self.gain = 0.0;
    }

    /// The gain for the next frame, and the advance past it.
    pub fn next_gain(&mut self) -> f64 {
        let gain = self.gain;
        if gain < 1.0 {
            self.gain = (gain + self.step).min(1.0);
        }
        gain
    }
}

/// A streaming Hermite resampler: consumes interleaved frames from a ring
/// and emits them at a fractional rate. The ratio is output frames per
/// input frame, so a ratio of `1.000035` stretches a 48 kHz source to a
/// 48.00168 kHz endpoint without a click.
#[derive(Clone, Debug)]
pub struct Resampler {
    channels: usize,
    ratio: f64,
    pos: f64,
    next_in: u64,
    history: VecDeque<[i32; MAX_CHANNELS]>,
    base: u64,
    produced: u64,
}

impl Resampler {
    /// A resampler for `channels` interleaved channels, at ratio 1.
    pub fn new(channels: u8) -> Self {
        Resampler {
            channels: channels as usize,
            ratio: 1.0,
            pos: 1.0,
            next_in: 0,
            history: VecDeque::with_capacity(4),
            base: 0,
            produced: 0,
        }
    }

    /// The current output/input ratio.
    pub fn ratio(&self) -> f64 {
        self.ratio
    }

    /// Set the ratio, clamped to a musically safe 0.5–2.0.
    pub fn set_ratio(&mut self, ratio: f64) {
        self.ratio = ratio.clamp(0.5, 2.0);
    }

    /// Frames emitted so far.
    pub fn produced(&self) -> u64 {
        self.produced
    }

    /// Forget the interpolation history.
    pub fn reset(&mut self) {
        self.pos = 1.0;
        self.next_in = 0;
        self.history.clear();
        self.base = 0;
        self.produced = 0;
    }

    fn trim(&mut self) {
        let keep_from = (self.pos.floor() as u64).saturating_sub(1);
        while self.base < keep_from {
            if self.history.pop_front().is_none() {
                self.base = keep_from;
                break;
            }
            self.base += 1;
        }
    }

    /// Advance over one output frame without producing sound — the
    /// realignment path's silent skip.
    pub fn skip(&mut self) {
        self.pos += self.ratio;
        self.produced += 1;
        self.trim();
    }

    /// Produce the next output frame, pulling as much input from `ring` as
    /// the four-point window needs. `false` means the ring starved.
    pub fn next_frame(&mut self, ring: &mut PcmRing, out: &mut [i32]) -> bool {
        let index = self.pos.floor() as u64;
        let first = index.saturating_sub(1);
        let last = index + 2;
        while self.next_in < first {
            if ring.is_empty() {
                return false;
            }
            let mut discard = [0i32; MAX_CHANNELS];
            ring.pop_frame(&mut discard);
            self.next_in += 1;
        }
        while self.next_in <= last {
            if ring.is_empty() {
                return false;
            }
            let mut frame = [0i32; MAX_CHANNELS];
            ring.pop_frame(&mut frame);
            self.history.push_back(frame);
            self.next_in += 1;
        }
        let at = (first - self.base) as usize;
        if at + 3 >= self.history.len() {
            return false;
        }
        let t = self.pos - index as f64;
        for (channel, slot) in out.iter_mut().enumerate().take(self.channels) {
            let p0 = self.history[at][channel] as f64;
            let p1 = self.history[at + 1][channel] as f64;
            let p2 = self.history[at + 2][channel] as f64;
            let p3 = self.history[at + 3][channel] as f64;
            let sample = hermite(p0, p1, p2, p3, t);
            *slot = (sample.round() as i32).clamp(MIN_SAMPLE, MAX_SAMPLE);
        }
        self.pos += self.ratio;
        self.produced += 1;
        self.trim();
        true
    }
}

fn hermite(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
    let t2 = t * t;
    let t3 = t2 * t;
    let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
    let h10 = t3 - 2.0 * t2 + t;
    let h01 = -2.0 * t3 + 3.0 * t2;
    let h11 = t3 - t2;
    h00 * p1 + h10 * (p2 - p0) * 0.5 + h01 * p2 + h11 * (p3 - p1) * 0.5
}

/// A remote audio endpoint as the synchronizer sees it. Host tests provide
/// [`SimSink`]; a real daemon wraps its 9P channel.
pub trait AudioSink {
    /// The endpoint's name.
    fn name(&self) -> &str;

    /// The format the endpoint plays.
    fn format(&self) -> PcmFormat;

    /// The measured one-way path's round trip.
    fn rtt_ns(&self) -> u64;

    /// The beacon's fixed hardware delay.
    fn hw_delay_ns(&self) -> u64;

    /// The endpoint's measured oscillator skew.
    fn drift_ppb(&self) -> i32;

    /// The endpoint's current `/dev/audiostat`.
    fn stat(&self) -> AudioStatRecord;

    /// Append wire-format PCM; the answer is the bytes taken.
    fn write_pcm(&mut self, pcm: &[u8]) -> usize;

    /// Let the endpoint's DAC consume `dt_ns` of its own clock. A real
    /// endpoint's hardware does this itself, so its implementation is a
    /// no-op; the simulation advances a ring.
    fn advance(&mut self, dt_ns: u64);

    /// Set the endpoint's local volume, 0–100.
    fn set_volume(&mut self, percent: u8);

    /// The endpoint's local volume.
    fn volume(&self) -> u8;
}

/// A deterministic endpoint: a DMA ring that drains at a crystal-skewed
/// rate and reports what a kernel `#A` would.
#[derive(Clone, Debug)]
pub struct SimSink {
    name: String,
    format: PcmFormat,
    ring: PcmRing,
    rtt_ns: u64,
    hw_delay_ns: u64,
    drift_ppb: i32,
    volume: u8,
    now_ns: u64,
    consume: f64,
}

impl SimSink {
    /// A silent endpoint with a ring of `capacity_frames`.
    pub fn new(
        name: impl Into<String>,
        format: PcmFormat,
        capacity_frames: usize,
        rtt_ns: u64,
        drift_ppb: i32,
        hw_delay_ns: u64,
    ) -> Result<SimSink, crate::stat::AudioErr> {
        Ok(SimSink {
            name: name.into(),
            format,
            ring: PcmRing::new(format, capacity_frames)?,
            rtt_ns,
            hw_delay_ns,
            drift_ppb,
            volume: 100,
            now_ns: 0,
            consume: 0.0,
        })
    }

    /// The endpoint's DMA ring.
    pub fn ring(&self) -> &PcmRing {
        &self.ring
    }

    /// The virtual clock the endpoint's DMA has reached.
    pub fn now_ns(&self) -> u64 {
        self.now_ns
    }
}

impl AudioSink for SimSink {
    fn name(&self) -> &str {
        &self.name
    }

    fn format(&self) -> PcmFormat {
        self.format
    }

    fn rtt_ns(&self) -> u64 {
        self.rtt_ns
    }

    fn hw_delay_ns(&self) -> u64 {
        self.hw_delay_ns
    }

    fn drift_ppb(&self) -> i32 {
        self.drift_ppb
    }

    fn stat(&self) -> AudioStatRecord {
        self.ring.stat(self.now_ns, self.drift_ppb)
    }

    fn write_pcm(&mut self, pcm: &[u8]) -> usize {
        let frame_bytes = self.format.frame_bytes();
        let frames = pcm.len() / frame_bytes;
        let channels = self.format.channels as usize;
        let width = self.format.bytes_per_sample();
        let mut frame = [0i32; MAX_CHANNELS];
        for index in 0..frames {
            let start = index * frame_bytes;
            for (channel, slot) in frame.iter_mut().enumerate().take(channels) {
                let at = start + channel * width;
                *slot = crate::ring::decode_sample(self.format, &pcm[at..at + width]);
                if self.volume < 100 {
                    *slot = *slot * self.volume as i32 / 100;
                }
            }
            self.ring.push_frame(&frame[..channels]);
        }
        frames * frame_bytes
    }

    fn advance(&mut self, dt_ns: u64) {
        let drift = 1.0 + self.drift_ppb as f64 / 1_000_000_000.0;
        self.consume += self.format.sample_rate as f64 * dt_ns as f64 * drift / 1_000_000_000.0;
        let frames = self.consume.floor() as usize;
        self.consume -= frames as f64;
        let channels = self.format.channels as usize;
        let mut frame = [0i32; MAX_CHANNELS];
        for _ in 0..frames {
            self.ring.pop_frame(&mut frame[..channels]);
        }
        self.now_ns = self.now_ns.saturating_add(dt_ns);
    }

    fn set_volume(&mut self, percent: u8) {
        self.volume = percent.min(100);
    }

    fn volume(&self) -> u8 {
        self.volume
    }
}

struct Endpoint {
    sink: Box<dyn AudioSink>,
    lead: EndpointLead,
    pi: PiController,
    resampler: Resampler,
    fade: MicroFade,
    jitter: PcmRing,
    target_frames: u32,
    phase_error_ns: i64,
    max_phase_error_ns: i64,
    realignments: u32,
}

/// The multi-endpoint engine: one source stream, one jitter ring and one
/// clock controller per endpoint.
pub struct SyncSession {
    format: PcmFormat,
    safety_ns: u64,
    clock_ns: u64,
    endpoints: Vec<Endpoint>,
}

impl SyncSession {
    /// Build a session over `sinks`, prime each endpoint's lead silence,
    /// and adopt its post-prime DMA level as the level to hold.
    pub fn new(
        format: PcmFormat,
        sinks: Vec<Box<dyn AudioSink>>,
        safety_ns: u64,
    ) -> Result<SyncSession, String> {
        format.validate().map_err(|error| error.to_string())?;
        for sink in &sinks {
            if sink.format() != format {
                return Err(format!(
                    "{}: format {} does not match {}",
                    sink.name(),
                    sink.format().tag(),
                    format.tag()
                ));
            }
        }
        let latencies: Vec<EndpointLatency> = sinks
            .iter()
            .map(|sink| {
                EndpointLatency::new(
                    sink.name(),
                    sink.rtt_ns(),
                    sink.stat().dac_buffered_frames,
                    format.sample_rate,
                    sink.hw_delay_ns(),
                )
            })
            .collect();
        let plan = plan_leads(&latencies, safety_ns);
        let mut endpoints = Vec::with_capacity(sinks.len());
        for (mut sink, lead) in sinks.into_iter().zip(plan.leads) {
            let frame_bytes = format.frame_bytes();
            let silent = vec![0u8; lead.lead_frames as usize * frame_bytes];
            sink.write_pcm(&silent);
            let target_frames = sink.stat().dac_buffered_frames;
            let mut jitter = PcmRing::new(format, jitter_capacity(safety_ns, format.sample_rate))
                .map_err(|error| error.to_string())?;
            jitter.fill_silence(frames_for(safety_ns, format.sample_rate) as usize);
            endpoints.push(Endpoint {
                sink,
                lead,
                pi: PiController::default(),
                resampler: Resampler::new(format.channels),
                fade: MicroFade::new(64),
                jitter,
                target_frames,
                phase_error_ns: 0,
                max_phase_error_ns: 0,
                realignments: 0,
            });
        }
        Ok(SyncSession { format, safety_ns, clock_ns: 0, endpoints })
    }

    /// The session's format.
    pub fn format(&self) -> PcmFormat {
        self.format
    }

    /// The jitter cushion.
    pub fn safety_ns(&self) -> u64 {
        self.safety_ns
    }

    /// The session's virtual clock.
    pub fn clock_ns(&self) -> u64 {
        self.clock_ns
    }

    /// The endpoints' names, in order.
    pub fn names(&self) -> Vec<&str> {
        self.endpoints.iter().map(|endpoint| endpoint.sink.name()).collect()
    }

    /// The alignment horizon every endpoint is playing toward.
    pub fn horizon_ns(&self) -> u64 {
        self.endpoints
            .first()
            .map(|endpoint| endpoint.lead.target_playout_ns)
            .unwrap_or(self.safety_ns)
    }

    /// One endpoint's alignment plan.
    pub fn lead_of(&self, name: &str) -> Option<&EndpointLead> {
        self.endpoints.iter().find(|endpoint| endpoint.sink.name() == name).map(|e| &e.lead)
    }

    /// One endpoint's path delay, oscillator skew and volume.
    pub fn sink_description(&self, name: &str) -> Option<(u64, i32, u8)> {
        self.endpoints.iter().find(|endpoint| endpoint.sink.name() == name).map(|endpoint| {
            (endpoint.sink.rtt_ns(), endpoint.sink.drift_ppb(), endpoint.sink.volume())
        })
    }

    /// One endpoint's current `/dev/audiostat`.
    pub fn stat_of(&self, name: &str) -> Option<AudioStatRecord> {
        self.endpoints.iter().find(|endpoint| endpoint.sink.name() == name).map(|e| e.sink.stat())
    }

    /// One endpoint's measured phase error, target minus actual level.
    pub fn phase_error_ns(&self, name: &str) -> Option<i64> {
        self.endpoints
            .iter()
            .find(|endpoint| endpoint.sink.name() == name)
            .map(|e| e.phase_error_ns)
    }

    /// The largest phase error seen since the last [`SyncSession::reset_peak`].
    pub fn max_phase_error_ns(&self, name: &str) -> Option<i64> {
        self.endpoints
            .iter()
            .find(|endpoint| endpoint.sink.name() == name)
            .map(|e| e.max_phase_error_ns)
    }

    /// Set one endpoint's local volume.
    pub fn set_sink_volume(&mut self, name: &str, percent: u8) -> bool {
        match self.endpoints.iter_mut().find(|endpoint| endpoint.sink.name() == name) {
            Some(endpoint) => {
                endpoint.sink.set_volume(percent);
                true
            }
            None => false,
        }
    }

    /// Set every endpoint's local volume.
    pub fn set_all_volumes(&mut self, percent: u8) {
        for endpoint in &mut self.endpoints {
            endpoint.sink.set_volume(percent);
        }
    }

    /// The endpoint's jitter ring starvation events.
    pub fn jitter_underruns(&self, name: &str) -> Option<u32> {
        self.endpoints
            .iter()
            .find(|endpoint| endpoint.sink.name() == name)
            .map(|e| e.jitter.underruns())
    }

    /// The endpoint's realignments.
    pub fn realignments(&self, name: &str) -> Option<u32> {
        self.endpoints.iter().find(|endpoint| endpoint.sink.name() == name).map(|e| e.realignments)
    }

    /// Forget the peak-error watermark, leaving the loop's state alone.
    pub fn reset_peak(&mut self) {
        for endpoint in &mut self.endpoints {
            endpoint.max_phase_error_ns = endpoint.phase_error_ns;
        }
    }

    /// Feed one source block to every endpoint's jitter ring.
    pub fn push_source(&mut self, pcm: &[u8]) -> usize {
        let mut taken = 0;
        for endpoint in &mut self.endpoints {
            taken = endpoint.jitter.push_bytes(pcm);
        }
        taken
    }

    /// Add an endpoint while the session runs. Its lead is measured
    /// against the existing endpoints' current levels; the ones already
    /// playing are not disturbed.
    pub fn add_sink(&mut self, mut sink: Box<dyn AudioSink>) -> Result<(), String> {
        if self.endpoints.iter().any(|endpoint| endpoint.sink.name() == sink.name()) {
            return Err(format!("duplicate sink: {}", sink.name()));
        }
        if sink.format() != self.format {
            return Err(format!("{}: wrong format {}", sink.name(), sink.format().tag()));
        }
        let mut latencies: Vec<EndpointLatency> = self
            .endpoints
            .iter()
            .map(|endpoint| {
                EndpointLatency::new(
                    endpoint.sink.name(),
                    endpoint.sink.rtt_ns(),
                    endpoint.sink.stat().dac_buffered_frames,
                    self.format.sample_rate,
                    endpoint.sink.hw_delay_ns(),
                )
            })
            .collect();
        latencies.push(EndpointLatency::new(
            sink.name(),
            sink.rtt_ns(),
            sink.stat().dac_buffered_frames,
            self.format.sample_rate,
            sink.hw_delay_ns(),
        ));
        let plan = plan_leads(&latencies, self.safety_ns);
        let lead = plan.leads.last().cloned().ok_or("no lead planned")?;
        let frame_bytes = self.format.frame_bytes();
        let silent = vec![0u8; lead.lead_frames as usize * frame_bytes];
        sink.write_pcm(&silent);
        let target_frames = sink.stat().dac_buffered_frames;
        let mut jitter =
            PcmRing::new(self.format, jitter_capacity(self.safety_ns, self.format.sample_rate))
                .map_err(|error| error.to_string())?;
        jitter.fill_silence(frames_for(self.safety_ns, self.format.sample_rate) as usize);
        self.endpoints.push(Endpoint {
            sink,
            lead,
            pi: PiController::default(),
            resampler: Resampler::new(self.format.channels),
            fade: MicroFade::new(64),
            jitter,
            target_frames,
            phase_error_ns: 0,
            max_phase_error_ns: 0,
            realignments: 0,
        });
        Ok(())
    }

    /// Drop an endpoint by name; `true` when one was there.
    pub fn remove_sink(&mut self, name: &str) -> bool {
        let before = self.endpoints.len();
        self.endpoints.retain(|endpoint| endpoint.sink.name() != name);
        self.endpoints.len() != before
    }

    /// One control epoch: measure every endpoint, update its loop, and
    /// send it the frames its clock asks for.
    pub fn tick(&mut self, dt_ns: u64) {
        let nominal = self.format.sample_rate as f64 * dt_ns as f64 / 1_000_000_000.0;
        let channels = self.format.channels as usize;
        for endpoint in &mut self.endpoints {
            let stat = endpoint.sink.stat();
            let error_ns = (endpoint.target_frames as i64 - stat.dac_buffered_frames as i64)
                * 1_000_000_000
                / self.format.sample_rate as i64;
            let action = endpoint.pi.control(error_ns, dt_ns);
            match action {
                ControlAction::Realign { error_ns } => {
                    endpoint.realignments = endpoint.realignments.saturating_add(1);
                    endpoint.fade.silence();
                    let frames = (error_ns.unsigned_abs() as u128 * self.format.sample_rate as u128
                        / 1_000_000_000) as usize;
                    if error_ns > 0 {
                        let silence = vec![
                            0u8;
                            frames
                                .min(endpoint.sink.stat().dac_ring_capacity as usize)
                                * self.format.frame_bytes()
                        ];
                        endpoint.sink.write_pcm(&silence);
                    } else {
                        for _ in 0..frames {
                            endpoint.resampler.skip();
                        }
                    }
                }
                ControlAction::Resample { .. } => {}
            }
            let feed_forward = endpoint.sink.drift_ppb() as f64 / 1_000_000_000.0;
            let ratio = 1.0 + feed_forward + endpoint.pi.correction();
            endpoint.resampler.set_ratio(ratio);
            let wanted = (nominal * ratio).round().max(0.0) as usize;
            let frame_bytes = self.format.frame_bytes();
            let mut pcm = vec![0u8; wanted * frame_bytes];
            let mut frame = [0i32; MAX_CHANNELS];
            for index in 0..wanted {
                if !endpoint.resampler.next_frame(&mut endpoint.jitter, &mut frame) {
                    frame = [0i32; MAX_CHANNELS];
                    endpoint.resampler.skip();
                }
                let gain = endpoint.fade.next_gain();
                if gain < 1.0 {
                    for sample in &mut frame[..channels] {
                        *sample = (*sample as f64 * gain).round() as i32;
                    }
                }
                crate::ring::encode_frame(
                    self.format,
                    &frame[..channels],
                    &mut pcm[index * frame_bytes..(index + 1) * frame_bytes],
                );
            }
            endpoint.sink.write_pcm(&pcm);
            endpoint.sink.advance(dt_ns);
            let after = endpoint.sink.stat().dac_buffered_frames;
            let error_after = (endpoint.target_frames as i64 - after as i64) * 1_000_000_000
                / self.format.sample_rate as i64;
            endpoint.phase_error_ns = error_after;
            if error_after.abs() > endpoint.max_phase_error_ns.abs() {
                endpoint.max_phase_error_ns = error_after;
            }
        }
        self.clock_ns = self.clock_ns.saturating_add(dt_ns);
    }
}

fn jitter_capacity(safety_ns: u64, rate: u32) -> usize {
    (frames_for(safety_ns, rate) as usize).saturating_mul(4).max(4096)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hermite_passes_through_the_sample_points() {
        assert!((hermite(1.0, 2.0, 3.0, 4.0, 0.0) - 2.0).abs() < 1e-9);
        assert!((hermite(1.0, 2.0, 3.0, 4.0, 1.0) - 3.0).abs() < 1e-9);
    }

    #[test]
    fn the_micro_fade_resumes_from_silence() {
        let mut fade = MicroFade::new(4);
        fade.silence();
        let gains: Vec<f64> = (0..5).map(|_| fade.next_gain()).collect();
        assert_eq!(gains, vec![0.0, 0.25, 0.5, 0.75, 1.0]);
        assert_eq!(fade.next_gain(), 1.0);
    }
}
