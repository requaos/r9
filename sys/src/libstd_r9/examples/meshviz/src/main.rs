#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use meshviz::collector::{Collector, PeerTarget};
use meshviz::layout::{
    EdgeSample, GraphModel, EDGE_FLAG_DEGRADED, EDGE_FLAG_RBAC_SHAPING,
};
use meshviz::probe::{
    LiveProbeTransport, ProbeCloser, ProbeConnection, ProbeConnectionFactory, ProbeError,
    SealedProbeConnection, connect_sealed,
};
use meshviz::view::{
    MeshVizApp, MeshVizState, MockPresenter, SceneScheduler, read_visibility_decision,
};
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
    endpoint: Option<String>,
    mount: String,
    uname: String,
    aname: String,
    rpc: String,
}

impl LiveOptions {
    fn defaults() -> Self {
        Self {
            domain: None,
            endpoint: None,
            mount: String::from("/net/mesh/stats"),
            uname: String::from("none"),
            aname: String::new(),
            rpc: String::from("/mnt/factotum/rpc"),
        }
    }
}

fn parse_args() -> Result<(bool, LiveOptions), String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut summary = false;
    let mut live = LiveOptions::defaults();
    let mut index = 0;
    while index < raw.len() {
        match raw[index].as_str() {
            "--once" | "--summary" | "--headless" => summary = true,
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
            "--mount" => {
                index += 1;
                live.mount = raw.get(index).ok_or("--mount needs a path")?.clone();
            }
            "--uname" => {
                index += 1;
                live.uname = raw.get(index).ok_or("--uname needs a name")?.clone();
            }
            "--aname" => {
                index += 1;
                live.aname = raw.get(index).ok_or("--aname needs a service")?.clone();
            }
            "--rpc" => {
                index += 1;
                live.rpc = raw.get(index).ok_or("--rpc needs a path")?.clone();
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
    Ok((summary, live))
}

fn main() {
    let (summary, live) = match parse_args() {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("meshviz: {error}");
            std::process::exit(2);
        }
    };
    if summary {
        print_fixture_summary();
        return;
    }
    if let Err(error) = run_gui(live) {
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
    rpc: String,
    uname: String,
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
        let rpc = meshsession::FileRpc::open(&self.rpc).map_err(ProbeError::Sealed)?;
        let mut params = meshsession::Params::new(&self.domain, &self.aname);
        params.uname = &self.uname;
        params.framing = meshsession::Framing::Ninep;
        params.max_msize = meshviz::probe::PROBE_MSIZE;
        let client = connect_sealed(data, rpc, &params)?;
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
            rpc: live.rpc.clone(),
            uname: live.uname.clone(),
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
