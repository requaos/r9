//! Host client for the isolated cpusrv interop gate.
use r9term_android_ffi::session::SessionRuntime;
use r9term_desktop::cli::Options;
use r9term_desktop::host::DesktopHost;
use r9term_desktop::session::{SessionConfig, SessionHandle};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn until_closed(running: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while running() {
        assert!(Instant::now() < deadline, "client remained connected after revocation");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [kind, port, domain, rpc] = args.as_slice() else {
        panic!("expected kind port domain rpc")
    };
    let host = DesktopHost::headless(320, 240);
    match kind.as_str() {
        "desktop" => {
            let options = Options {
                host: "127.0.0.1".into(),
                port: port.parse().unwrap(),
                user: "glenda".into(),
                domain: domain.clone(),
                profile: Some("cpu".into()),
                factotum_rpc: Some(rpc.clone()),
                ..Options::default()
            };
            let host = Arc::new(host);
            let config = SessionConfig::from_options(&options).unwrap();
            let session = SessionHandle::spawn(config, host.clone(), host.frames());
            until_closed(|| session.is_running());
        }
        "android" => {
            let runtime = Arc::new(SessionRuntime::new(host));
            let id = runtime
                .connect_profile(
                    format!("127.0.0.1:{port}"),
                    domain.clone(),
                    "glenda".into(),
                    "cpu",
                    rpc,
                )
                .unwrap();
            assert_eq!(runtime.session(id).unwrap().info.domain, domain.clone());
            until_closed(|| !runtime.is_empty());
        }
        _ => panic!("unexpected client"),
    }
}
