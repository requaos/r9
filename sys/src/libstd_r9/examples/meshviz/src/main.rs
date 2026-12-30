#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use meshviz::collector::{Collector, PeerTarget};
use meshviz::layout::{
    EdgeSample, GraphModel, EDGE_FLAG_DEGRADED, EDGE_FLAG_RBAC_SHAPING,
};
use meshviz::probe::{
    LiveProbeTransport, ProbeCloser, ProbeConnection, ProbeConnectionFactory, ProbeError,
    ProbeJob, SealedProbeConnection, connect_sealed, relative_deadline_ns,
};
use meshviz::view::{
    MeshVizApp, MeshVizState, MockPresenter, SceneScheduler, read_visibility_decision,
};
use meshviz::wire::EdgeFlags;
use r9_draw::input::{Keyboardctl, Mousectl};
use r9_draw::Rectangle;
use r9_gpui::text::TextPainter;
use r9_gpui::{R9Platform, WindowOptions};

fn fixture_state() -> meshviz::view::MeshVizState {
    let mut graph = GraphModel::new(Some(1));
    graph.add_node(1, "local");
    graph.add_node(2, "alpha");
    graph.add_node(3, "beta");
    graph.add_node(4, "gamma");

    let mut healthy = EdgeSample::fixture(1, 1, 1, 2);
    healthy.srtt_us = 400;
    healthy.min_rtt_us = 390;
    healthy.policy_seq = 42;
    graph.insert_edge(healthy);

    let mut shaping = EdgeSample::fixture(1, 2, 1, 3);
    shaping.srtt_us = 500;
    shaping.min_rtt_us = 390;
    shaping.rttvar_us = 40;
    shaping.feedback_scale_q8 = 191;
    shaping.flags = EDGE_FLAG_RBAC_SHAPING;
    shaping.policy_seq = 42;
    graph.insert_edge(shaping);

    let mut degraded = EdgeSample::fixture(1, 3, 1, 4);
    degraded.srtt_us = 900;
    degraded.min_rtt_us = 390;
    degraded.feedback_scale_q8 = 128;
    degraded.flags = EDGE_FLAG_RBAC_SHAPING | EDGE_FLAG_DEGRADED;
    degraded.policy_seq = 43;
    graph.insert_edge(degraded);

    let mut heavy = EdgeSample::fixture(2, 1, 2, 3);
    heavy.srtt_us = 780;
    heavy.min_rtt_us = 390;
    heavy.rttvar_us = 20;
    heavy.prev_drop_count = Some(2);
    heavy.drop_count = 3;
    heavy.feedback_scale_q8 = 38;
    heavy.flags = EDGE_FLAG_RBAC_SHAPING;
    heavy.policy_seq = 44;
    let heavy_key = graph.insert_edge(heavy);

    let mut state =
        meshviz::view::MeshVizState::new(graph, Rectangle::from_coords(0, 0, 960, 600));
    state.select_edge(Some(heavy_key));
    state
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(1)
}

enum AppEvent {
    Mouse(r9_draw::input::MouseEvent),
    Key(char),
    Desktop,
}

#[derive(Clone, Debug, Default)]
struct LiveOptions {
    domain: Option<String>,
    profile: String,
    endpoint: Option<String>,
    node: Option<String>,
    mount: String,
    uname: String,
    service: String,
    aname: String,
    rpc: String,
    repeat: u32,
    probes: u32,
    probe_delay_ms: u64,
    wait_file: Option<String>,
    expect_denied: bool,
}

impl LiveOptions {
    fn defaults() -> Self {
        Self {
            domain: None,
            profile: String::from("meshviz"),
            endpoint: None,
            node: None,
            mount: String::from("/net/mesh/stats"),
            uname: String::from("none"),
            service: String::from("/mnt/export"),
            aname: String::new(),
            rpc: String::from("/mnt/factotum/rpc"),
            repeat: 1,
            probes: 200,
            probe_delay_ms: 0,
            wait_file: None,
            expect_denied: false,
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum RunMode {
    Gui,
    Summary,
    WindowOnce,
    ProbeOnce,
    ProbeSoak,
}

fn parse_args() -> Result<(RunMode, LiveOptions), String> {
    parse_args_from(std::env::args().skip(1).collect())
}

fn parse_args_from(raw: Vec<String>) -> Result<(RunMode, LiveOptions), String> {
    let mut mode = RunMode::Gui;
    let mut live = LiveOptions::defaults();
    let mut index = 0;
    while index < raw.len() {
        match raw[index].as_str() {
            "--once" | "--summary" | "--headless" => mode = RunMode::Summary,
            "--window-once" => mode = RunMode::WindowOnce,
            "--probe-once" => mode = RunMode::ProbeOnce,
            "--probe-soak" => mode = RunMode::ProbeSoak,
            "--live" => {
                index += 1;
                live.endpoint = Some(
                    raw.get(index)
                        .ok_or("--live needs an endpoint")?
                        .clone(),
                );
            }
            "--domain" => {
                index += 1;
                live.domain = Some(
                    raw.get(index)
                        .ok_or("--domain needs a domain")?
                        .clone(),
                );
            }
            "--node" => {
                index += 1;
                live.node = Some(raw.get(index).ok_or("--node needs a node id")?.clone());
            }
            "--mount" => {
                index += 1;
                live.mount = raw.get(index).ok_or("--mount needs a path")?.clone();
            }
            "--uname" => {
                index += 1;
                live.uname = raw.get(index).ok_or("--uname needs a name")?.clone();
            }
            "--profile" => {
                index += 1;
                live.profile = raw.get(index).ok_or("--profile needs a name")?.clone();
            }
            "--service" => {
                index += 1;
                live.service = raw.get(index).ok_or("--service needs a name")?.clone();
            }
            "--aname" => {
                index += 1;
                live.aname = raw.get(index).ok_or("--aname needs a name")?.clone();
            }
            "--rpc" => {
                index += 1;
                live.rpc = raw.get(index).ok_or("--rpc needs a path")?.clone();
            }
            "--repeat" => {
                index += 1;
                let value = raw.get(index).ok_or("--repeat needs a count")?;
                live.repeat = value
                    .parse::<u32>()
                    .map_err(|_| "--repeat needs a count".to_string())?;
                if !(1..=64).contains(&live.repeat) {
                    return Err("--repeat must be 1..=64".into());
                }
            }
            "--wait-file" => {
                index += 1;
                live.wait_file = Some(
                    raw.get(index).ok_or("--wait-file needs a path")?.clone(),
                );
            }
            "--expect-denied" => live.expect_denied = true,
            "--probe-delay-ms" => {
                index += 1;
                let value = raw.get(index).ok_or("--probe-delay-ms needs milliseconds")?;
                live.probe_delay_ms = value
                    .parse::<u64>()
                    .map_err(|_| "--probe-delay-ms needs milliseconds".to_string())?;
                if live.probe_delay_ms > 1_000 {
                    return Err("--probe-delay-ms must be 0..=1000".into());
                }
            }
            "--probes" => {
                index += 1;
                let value = raw.get(index).ok_or("--probes needs a count")?;
                live.probes = value
                    .parse::<u32>()
                    .map_err(|_| "--probes needs a count".to_string())?;
                if !(1..=10_000).contains(&live.probes) {
                    return Err("--probes must be 1..=10000".into());
                }
            }
            other => return Err(format!("unknown argument {other}")),
        }
        index += 1;
    }
    if live.endpoint.is_some() {
        if live.domain.is_none() {
            return Err("--live requires --domain".into());
        }
    } else if live.domain.is_some() {
        return Err("--domain requires --live".into());
    }
    if matches!(mode, RunMode::ProbeOnce | RunMode::ProbeSoak) && live.endpoint.is_none() {
        return Err("--probe-once/--probe-soak requires --live <endpoint>".into());
    }
    Ok((mode, live))
}

fn main() {
    let (mode, live) = match parse_args() {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("meshviz: {error}");
            std::process::exit(2);
        }
    };
    if mode == RunMode::Summary {
        print_fixture_summary();
        return;
    }
    let result = match mode {
        RunMode::WindowOnce => run_window_once(),
        RunMode::ProbeOnce => run_probe_once(&live),
        RunMode::ProbeSoak => run_probe_soak(&live),
        RunMode::Gui => run_gui(live),
        RunMode::Summary => Ok(()),
    };
    if let Err(error) = result {
        eprintln!("meshviz: {error}");
        std::process::exit(1);
    }
}

struct NetTcpCloser {
    ctl: Mutex<Option<File>>,
}

impl ProbeCloser for NetTcpCloser {
    fn close(&self) -> u64 {
        if let Some(mut ctl) = self.ctl.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = ctl.write_all(b"hangup\n");
            let _ = ctl.flush();
        }
        0
    }
}

struct LiveFactory {
    domain: String,
    profile: String,
    node: Option<String>,
    rpc: String,
    uname: String,
    service: String,
    aname: String,
}

fn open_net_tcp(dial: &str) -> Result<(File, File), String> {
    let mut clone = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/net/tcp/clone")
        .map_err(|error| format!("/net/tcp/clone: {error}"))?;
    let mut id = String::new();
    clone.read_to_string(&mut id).map_err(|error| format!("tcp clone: {error}"))?;
    let id = id.trim().to_owned();
    let ctl_path = format!("/net/tcp/{id}/ctl");
    let mut ctl = OpenOptions::new()
        .write(true)
        .open(&ctl_path)
        .map_err(|error| format!("{ctl_path}: {error}"))?;
    ctl.write_all(format!("connect {dial}\n").as_bytes())
        .map_err(|error| format!("tcp connect {dial}: {error}"))?;
    drop(ctl);
    let data = OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!("/net/tcp/{id}/data"))
        .map_err(|error| format!("/net/tcp/{id}/data: {error}"))?;
    let ctl = OpenOptions::new()
        .write(true)
        .open(&ctl_path)
        .map_err(|error| format!("{ctl_path}: {error}"))?;
    Ok((data, ctl))
}

impl ProbeConnectionFactory for LiveFactory {
    fn connect(
        &mut self,
        target: &PeerTarget,
        _now_ms: u64,
    ) -> Result<Box<dyn ProbeConnection>, ProbeError> {
        let dial = target
            .endpoint
            .strip_prefix("tcp!")
            .unwrap_or(&target.endpoint);
        let (data, ctl) =
            open_net_tcp(dial).map_err(ProbeError::Io)?;
        let closer: Arc<dyn ProbeCloser> =
            Arc::new(NetTcpCloser { ctl: Mutex::new(Some(ctl)) });
        let _ = (&self.node, &self.domain);
        let rpc = meshsession::FileRpc::open(&self.rpc).map_err(ProbeError::Sealed)?;
        let profile = if self.profile.is_empty() { "meshviz" } else { &self.profile };
        let client = connect_sealed(data, rpc, profile, &self.service, &self.uname)?;
        let mut connection = SealedProbeConnection::from_client(client, closer);
        connection.set_attach_names(&self.uname, &self.aname);
        Ok(Box::new(connection))
    }
}

fn print_fixture_summary() {
    let state = fixture_state();
    let mut scheduler = SceneScheduler::new();
    let mut presenter = MockPresenter::new();
    scheduler.request_frame();
    let frame_id = scheduler
        .run_frame_with_presenter(&state, &mut presenter)
        .expect("scheduled fixture frame");
    let scene = presenter.frames.first().expect("presented scene");

    println!("meshviz fixture shell");
    println!(
        "frame={frame_id} presentations={} instructions={} digest={:016x}",
        presenter.present_count,
        scene.len(),
        scene.oracle_digest()
    );
    print!("{}", scene.oracle_summary());

    let idle = scheduler.run_frame_with_presenter(&state, &mut presenter);
    println!(
        "idle: submitted={} presentations={} builds={} submissions={}",
        idle.is_some(),
        presenter.present_count,
        scheduler.stats.builds,
        scheduler.stats.submissions
    );
}

fn spawn_input_threads(tx: mpsc::Sender<AppEvent>) {
    let mouse_tx = tx.clone();
    let _ = std::thread::Builder::new()
        .name("meshviz-mouse".into())
        .spawn(move || {
            if let Ok(mut mouse) = Mousectl::open() {
                while let Ok(event) = mouse.read() {
                    if mouse_tx.send(AppEvent::Mouse(event)).is_err() {
                        break;
                    }
                }
            }
        });
    let key_tx = tx.clone();
    let _ = std::thread::Builder::new()
        .name("meshviz-keyboard".into())
        .spawn(move || {
            if let Ok(mut keyboard) = Keyboardctl::open() {
                while let Ok(rune) = keyboard.read_rune() {
                    if key_tx.send(AppEvent::Key(rune)).is_err() {
                        break;
                    }
                }
            }
        });
    let desktop_tx = tx;
    let _ = std::thread::Builder::new()
        .name("meshviz-vdesk".into())
        .spawn(move || {
            if let Ok(mut events) = std::fs::File::open("/dev/wsys/vdeskevent") {
                let mut buf = [0u8; 64];
                loop {
                    match events.read(&mut buf) {
                        Ok(0) => break,
                        Ok(_) => {
                            if desktop_tx.send(AppEvent::Desktop).is_err() {
                                break;
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            }
        });
}

fn run_window_once() -> Result<(), String> {
    let platform = R9Platform::new("meshviz").map_err(|error| format!("platform: {error}"))?;
    let window = platform
        .open_window(WindowOptions::new("meshviz", 960, 600))
        .map_err(|error| format!("window: {error}"))?;
    let painter = match window.shared_atlas() {
        Some(atlas) => TextPainter::with_shared_atlas(atlas),
        None => TextPainter::new(),
    };
    let bounds = window.bounds();
    let viewport = Rectangle::from_coords(
        0,
        0,
        bounds.size.width.0.round().max(1.0) as i32,
        bounds.size.height.0.round().max(1.0) as i32,
    );
    let mut state = fixture_state();
    state.set_viewport(viewport);
    let mut app = MeshVizApp::fixture(state);
    app.request_frame();
    let first = app
        .render_frame(&window, &painter)
        .map_err(|error| format!("frame: {error}"))?
        .ok_or("scheduled frame was not presented")?;
    if app
        .render_frame(&window, &painter)
        .map_err(|error| format!("idle frame: {error}"))?
        .is_some()
    {
        return Err("idle window-once frame was presented".into());
    }
    println!(
        "meshviz: window-once presented={} sequence={} software={} text={}",
        app.frames_presented,
        app.last_frame_sequence.unwrap_or(0),
        first.software,
        painter.visible_text().contains("Mesh Telemetry")
    );
    Ok(())
}

fn wait_for_probe_file(path: &str) -> Result<(), String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    while !std::path::Path::new(path).exists() {
        if std::time::Instant::now() >= deadline {
            return Err(format!("probe wait file {path} never appeared"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn run_probe_once(live: &LiveOptions) -> Result<(), String> {
    let endpoint = live
        .endpoint
        .clone()
        .ok_or("--probe-once requires --live <endpoint>")?;
    let domain = live.domain.clone().ok_or("--probe-once requires --domain")?;
    let mut factory = LiveFactory {
        domain,
        profile: live.profile.clone(),
        node: live.node.clone(),
        rpc: live.rpc.clone(),
        uname: live.uname.clone(),
        service: live.service.clone(),
        aname: live.aname.clone(),
    };
    let target = PeerTarget::new(1, 1, (1, 2), live.mount.clone(), endpoint.clone())
        .with_identity(0, 1000, 1);
    let mut connection = factory
        .connect(&target, now_ms())
        .map_err(|error| format!("probe connect: {error}"))?;
    let deadline_ns =
        relative_deadline_ns(1_000).map_err(|error| format!("probe deadline: {error}"))?;
    let job = ProbeJob {
        path: live.mount.clone(),
        offset: 0,
        count: meshviz::wire::MAX_R9MS_RESPONSE_BYTES as u32,
        format: meshviz::wire::RecordFormat::R9ms,
        deadline_ns: Some(deadline_ns),
    };
    let closer = connection.closer();
    for iteration in 0..live.repeat {
        if iteration > 0
            && let Some(path) = &live.wait_file
        {
            wait_for_probe_file(path)?;
        }
        let result = match connection.execute(&job) {
            Ok(result) => result,
            Err(ProbeError::PermissionDenied) if live.expect_denied => {
                let close_bytes = closer.close();
                println!(
                    "meshviz: probe-once endpoint={} denied=1 close_bytes={close_bytes}",
                    endpoint
                );
                return Ok(());
            }
            Err(error) => {
                let _ = closer.close();
                return Err(format!("probe execute: {error}"));
            }
        };
        if live.expect_denied {
            let _ = closer.close();
            return Err("probe succeeded where permission denied was expected".into());
        }
        let records = if result.data.is_empty() {
            Vec::new()
        } else {
            meshviz::wire::decode_r9ms_page(&result.data)
                .map_err(|error| format!("probe decode: {error:?}"))?
        };
        let shaping = records
            .iter()
            .filter(|row| row.state_flags.contains(EdgeFlags::RBAC_SHAPING))
            .count();
        let policy_seq = records.first().map_or(0, |row| row.policy_seq);
        println!(
            "meshviz: probe-once endpoint={} records={} bytes={} shaping={} policy_seq={} iteration={} request_wire={} response_wire={}",
            endpoint,
            records.len(),
            result.data.len(),
            shaping,
            policy_seq,
            iteration + 1,
            result.request_wire_bytes,
            result.response_wire_bytes
        );
    }
    let close_bytes = closer.close();
    println!("meshviz: probe-close bytes={close_bytes}");
    Ok(())
}

fn percentile(sorted: &[u64], p: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((p * sorted.len()) + 99) / 100;
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

fn run_probe_soak(live: &LiveOptions) -> Result<(), String> {
    let endpoint = live
        .endpoint
        .clone()
        .ok_or("--probe-soak requires --live <endpoint>")?;
    let domain = live.domain.clone().ok_or("--probe-soak requires --domain")?;
    let mut factory = LiveFactory {
        domain,
        profile: live.profile.clone(),
        node: live.node.clone(),
        rpc: live.rpc.clone(),
        uname: live.uname.clone(),
        service: live.service.clone(),
        aname: live.aname.clone(),
    };
    let target = PeerTarget::new(1, 1, (1, 2), live.mount.clone(), endpoint.clone())
        .with_identity(0, 1000, 1);
    let mut connection = factory
        .connect(&target, now_ms())
        .map_err(|error| format!("probe connect: {error}"))?;
    let deadline_ns =
        relative_deadline_ns(1_000).map_err(|error| format!("probe deadline: {error}"))?;
    let job = ProbeJob {
        path: live.mount.clone(),
        offset: 0,
        count: meshviz::wire::MAX_R9MS_RESPONSE_BYTES as u32,
        format: meshviz::wire::RecordFormat::R9ms,
        deadline_ns: Some(deadline_ns),
    };
    let closer = connection.closer();
    let mut latency_ns = Vec::with_capacity(live.probes as usize);
    let mut wire_bytes = Vec::with_capacity(live.probes as usize);
    let mut request_bytes = 0u64;
    let mut response_bytes = 0u64;
    let mut last_records = 0usize;
    let mut last_data_bytes = 0usize;
    let mut last_shaping = 0usize;
    let mut last_policy_seq = 0u64;
    let started = Instant::now();
    for iteration in 0..live.probes {
        if iteration > 0 && live.probe_delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(live.probe_delay_ms));
        }
        let step_started = Instant::now();
        let result = connection.execute(&job).map_err(|error| {
            let _ = closer.close();
            format!("probe soak execute: {error}")
        })?;
        latency_ns.push(step_started.elapsed().as_nanos().min(u64::MAX as u128) as u64);
        let records = if result.data.is_empty() {
            Vec::new()
        } else {
            meshviz::wire::decode_r9ms_page(&result.data)
                .map_err(|error| format!("probe soak decode: {error:?}"))?
        };
        last_records = records.len();
        last_data_bytes = result.data.len();
        last_shaping = records
            .iter()
            .filter(|row| row.state_flags.contains(EdgeFlags::RBAC_SHAPING))
            .count();
        last_policy_seq = records.first().map_or(0, |row| row.policy_seq);
        request_bytes = request_bytes.saturating_add(result.request_wire_bytes);
        response_bytes = response_bytes.saturating_add(result.response_wire_bytes);
        wire_bytes.push(result.total_wire_bytes());
    }
    let total_ns = started.elapsed().as_nanos().max(1) as u64;
    let probes_per_s = (u64::from(live.probes).saturating_mul(1_000_000_000)) / total_ns;
    latency_ns.sort_unstable();
    wire_bytes.sort_unstable();
    let p50_us = percentile(&latency_ns, 50) / 1_000;
    let p95_us = percentile(&latency_ns, 95) / 1_000;
    let p99_us = percentile(&latency_ns, 99) / 1_000;
    let max_us = latency_ns.last().copied().unwrap_or(0) / 1_000;
    let bytes_per_probe =
        request_bytes.saturating_add(response_bytes) / u64::from(live.probes).max(1);
    println!(
        "meshviz: probe-soak endpoint={} probes={} ok={} records={} last_bytes={} shaping={} policy_seq={} request_bytes={} response_bytes={} bytes_per_probe={} wire_p50={} wire_p95={} wire_p99={} probes_per_s={} p50_us={} p95_us={} p99_us={} max_us={}",
        endpoint,
        live.probes,
        live.probes,
        last_records,
        last_data_bytes,
        last_shaping,
        last_policy_seq,
        request_bytes,
        response_bytes,
        bytes_per_probe,
        percentile(&wire_bytes, 50),
        percentile(&wire_bytes, 95),
        percentile(&wire_bytes, 99),
        probes_per_s,
        p50_us,
        p95_us,
        p99_us,
        max_us
    );
    let close_bytes = closer.close();
    println!("meshviz: probe-close bytes={close_bytes}");
    Ok(())
}

fn run_gui(live: LiveOptions) -> Result<(), String> {
    let platform = R9Platform::new("meshviz").map_err(|error| format!("platform: {error}"))?;
    let window = platform
        .open_window(WindowOptions::new("meshviz", 960, 600))
        .map_err(|error| format!("window: {error}"))?;
    let painter = match window.shared_atlas() {
        Some(atlas) => TextPainter::with_shared_atlas(atlas),
        None => TextPainter::new(),
    };
    let viewport = Rectangle::from_coords(
        0,
        0,
        window.bounds().size.width.0.round().max(1.0) as i32,
        window.bounds().size.height.0.round().max(1.0) as i32,
    );
    let mut app = if let Some(endpoint) = live.endpoint.clone() {
        let domain = live.domain.clone().ok_or("--live requires --domain")?;
        let mut state = MeshVizState::empty(viewport);
        state.set_viewport(viewport);
        let factory = LiveFactory {
            domain,
            profile: live.profile.clone(),
            node: live.node.clone(),
            rpc: live.rpc.clone(),
            uname: live.uname.clone(),
            service: live.service.clone(),
            aname: live.aname.clone(),
        };
        let transport = LiveProbeTransport::new(Box::new(factory));
        let mut app = MeshVizApp::new(
            state,
            Collector::new(),
            Box::new(transport),
        );
        let target = PeerTarget::new(1, 1, (1, 2), live.mount.clone(), endpoint)
            .with_identity(0, 1000, 1);
        app.add_peer(target, now_ms())
            .map_err(|error| format!("add live peer: {error:?}"))?;
        app
    } else {
        let mut state = fixture_state();
        state.set_viewport(viewport);
        MeshVizApp::fixture(state)
    };
    let initial = read_visibility_decision();
    app.apply_visibility(initial, now_ms());

    let (tx, rx) = mpsc::channel::<AppEvent>();
    spawn_input_threads(tx);
    let mut previous_buttons = 0i32;
    loop {
        let now = now_ms();
        let decision = read_visibility_decision();
        if app.apply_visibility(decision, now) && !decision.quiesced {
            app.request_frame();
        }
        app.tick(now);
        app.render_frame(&window, &painter)
            .map_err(|error| format!("frame: {error}"))?;

        let mut quit = false;
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(first) => {
                let mut batch = vec![first];
                while let Ok(event) = rx.try_recv() {
                    batch.push(event);
                }
                for event in batch {
                    match event {
                        AppEvent::Mouse(event) if event.resized => {
                            let _ = window.reattach();
                            let bounds = window.bounds();
                            app.resize(Rectangle::from_coords(
                                0,
                                0,
                                bounds.size.width.0.round().max(1.0) as i32,
                                bounds.size.height.0.round().max(1.0) as i32,
                            ));
                        }
                        AppEvent::Mouse(event) => {
                            let left = event.has_button(r9_draw::input::BUTTON_1);
                            if left && previous_buttons & r9_draw::input::BUTTON_1 == 0 {
                                let local = window.local_position(event.xy);
                                app.handle_click(
                                    local.x.0.round() as i32,
                                    local.y.0.round() as i32,
                                );
                            }
                            let _ = window.handle_mouse(event);
                            previous_buttons = event.buttons;
                        }
                        AppEvent::Key(rune) => {
                            if app.handle_key(rune) {
                                quit = true;
                            }
                        }
                        AppEvent::Desktop => {
                            app.request_frame();
                        }
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {}
        }
        if quit {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{LiveOptions, parse_args_from};

    #[test]
    fn live_service_and_attach_aname_are_independent() {
        let (_, defaults) = parse_args_from(vec![]).expect("defaults");
        assert_eq!(defaults.service, "/mnt/export");
        assert_eq!(defaults.profile, "meshviz");
        assert_eq!(defaults.aname, "");

        let (_, custom) = parse_args_from(vec![
            "--service".into(),
            "/mnt/export".into(),
            "--profile".into(),
            "mesh".into(),
            "--aname".into(),
            String::new(),
            "--uname".into(),
            "glenda".into(),
        ])
        .expect("canonical names");
        assert_eq!(custom.service, "/mnt/export");
        assert_eq!(custom.profile, "mesh");
        assert_eq!(custom.aname, "");

        let (_, explicit_attach) = parse_args_from(vec![
            "--service".into(),
            "/mnt/export".into(),
            "--aname".into(),
            "/not-the-export-root".into(),
        ])
        .expect("independent attach name");
        assert_eq!(explicit_attach.service, "/mnt/export");
        assert_eq!(explicit_attach.aname, "/not-the-export-root");
    }

    #[test]
    fn live_options_default_service_is_not_empty_attach_aname() {
        let defaults = LiveOptions::defaults();
        assert!(!defaults.service.is_empty());
        assert!(defaults.aname.is_empty());
    }

    #[test]
    fn probe_delay_is_bounded_and_defaults_to_unthrottled() {
        let defaults = LiveOptions::defaults();
        assert_eq!(defaults.probe_delay_ms, 0);
        let (_, paced) = parse_args_from(vec![
            "--probe-soak".into(),
            "--live".into(),
            "127.0.0.1!564".into(),
            "--domain".into(),
            "mesh".into(),
            "--probe-delay-ms".into(),
            "10".into(),
        ])
        .expect("paced soak");
        assert_eq!(paced.probe_delay_ms, 10);
        assert!(parse_args_from(vec!["--probe-delay-ms".into(), "1001".into()]).is_err());
        assert!(parse_args_from(vec!["--probe-delay-ms".into(), "nope".into()]).is_err());
    }
}
