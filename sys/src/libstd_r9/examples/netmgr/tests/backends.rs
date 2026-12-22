//! Live backend file-format tests (temp trees) and mock backend tests.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use netmgr::backend::{
    ConnectCall, DhcpStatus, FactotumBackend, LiveFactotumBackend, LiveNetBackend,
    MockFactotumBackend, MockNetBackend, NetBackend, build_ip_details, normalize_mac,
    parse_ether_stats, parse_ip_mode_hint, parse_ipconfig_status, parse_ipifc_local,
    parse_ipifc_status, parse_iproute, parse_ndb, poll_snapshot,
};
use netmgr::{Adapter, IpMode, Media, SecretString, WifiSecurity, WifiState};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempTree {
    root: PathBuf,
}

impl TempTree {
    fn new(tag: &str) -> Self {
        let id = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("netmgr-test-{}-{}-{id}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    fn write(&self, relative: &str, content: &str) {
        let path = self.path(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn mkdir(&self, relative: &str) {
        fs::create_dir_all(self.path(relative)).unwrap();
    }

    fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.path(relative)).unwrap()
    }

    fn root_str(&self) -> String {
        self.root.to_string_lossy().into_owned()
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn status_text(device: &str, lines: &[(&str, &str, &str)]) -> String {
    let mut out = format!(
        "device {device} maxtu 1500 sendra 0 recvra 0 mflag 0 oflag 0 maxraint 0 minraint 0 linkmtu 0 reachtime 0 rxmitra 0 ttl 0 routerlt 0 pktin 0 pktout 0 errin 0 errout 0\n"
    );
    for (local, mask, remote) in lines {
        out.push_str(&format!("\t{local:<40} {mask:<10} {remote:<40} 4294967295   4294967295\n"));
    }
    if lines.is_empty() {
        out.push('\n');
    }
    out
}

#[test]
fn live_net_backend_reads_ether_tree_ipifc_config_and_scan() {
    let tree = TempTree::new("live-net");
    tree.mkdir("ether0");
    tree.write("ether0/media", "wired\n");
    tree.write("ether0/addr", "001b213c4d5e");
    tree.write(
        "ether0/stats",
        "in: 10\nlink: 1\nout: 20\ncrc errs: 0\nmbps: 1000\naddr: 001b213c4d5e\n",
    );
    tree.mkdir("ether1");
    tree.write("ether1/media", "wireless\n");
    tree.write("ether1/addr", "d8:3a:dd:11:22:33\n");
    tree.write("ether1/stats", "in: 1\nlink: 1\nout: 2\n");
    tree.write(
        "ether1/wifistatus",
        "state=connected\nessid=Cafe%20Net\nbssid=aa:bb:cc:dd:ee:ff\nrssi=-61\nchannel=6\nsecurity=wpa2\nlink=up\n",
    );
    tree.write(
        "ether1/wifiscan",
        "Cafe%20Net\taa:bb:cc:dd:ee:ff\t-61\t6\twpa2\t1\nguest\taa:bb:cc:dd:ee:01\t-72\t1\topen\t0\n",
    );
    tree.write("ether1/wifictl", "");
    tree.write(
        "ipifc/0/status",
        &status_text(
            "/net/ether0",
            &[
                ("10.0.0.2", "255.255.255.0", "0.0.0.0"),
                ("2001:db8::2", "ffff:ffff:ffff:ffff::", "::"),
            ],
        ),
    );
    tree.write(
        "ipifc/1/status",
        &status_text("/net/ether1", &[("10.0.0.24", "255.255.255.0", "0.0.0.0")]),
    );
    tree.write("iproute", "0.0.0.0         0.0.0.0         10.0.0.1        4iu  none       0\n");
    tree.write(
        "ndb",
        "ip=10.0.0.2 sys=r9 dns=10.0.0.53 dns=10.0.0.54\nip=10.0.0.24 sys=r9 dns=10.0.0.99\n",
    );
    tree.write("ipconfig", "ether0 dhcp\n");

    let mut backend = LiveNetBackend::with_roots([tree.root_str()]);
    let adapters = backend.list_adapters().unwrap();
    assert_eq!(adapters.len(), 2);
    let wired = &adapters[0];
    assert_eq!(wired.name, "ether0");
    assert_eq!(wired.media, Media::Wired);
    assert_eq!(wired.mac, "00:1b:21:3c:4d:5e");
    assert!(wired.link_up);
    assert_eq!(wired.speed_mbps, Some(1000));
    assert_eq!(wired.ipv4.as_deref(), Some("10.0.0.2"));
    assert_eq!(wired.ipv6.as_deref(), Some("2001:db8::2"));
    assert_eq!(wired.netmask.as_deref(), Some("255.255.255.0"));
    assert_eq!(wired.gateway.as_deref(), Some("10.0.0.1"));
    assert_eq!(wired.dns, vec!["10.0.0.53", "10.0.0.54"]);
    assert_eq!(wired.ip_mode, IpMode::Dhcp);

    let wifi = &adapters[1];
    assert_eq!(wifi.name, "ether1");
    assert_eq!(wifi.media, Media::Wireless);
    assert_eq!(wifi.mac, "d8:3a:dd:11:22:33");
    assert!(wifi.link_up);
    assert_eq!(wifi.wifi_state, Some(WifiState::Connected));
    assert_eq!(wifi.essid.as_deref(), Some("Cafe Net"));
    assert_eq!(wifi.bssid.as_deref(), Some("aa:bb:cc:dd:ee:ff"));
    assert_eq!(wifi.security, Some(WifiSecurity::Wpa2));
    assert_eq!(wifi.rssi, Some(-61));
    assert_eq!(wifi.channel, Some(6));
    assert_eq!(wifi.ipv4.as_deref(), Some("10.0.0.24"));
    assert_eq!(wifi.dns, vec!["10.0.0.99"]);
    // No explicit hint for ether1 -> static fallback for configured IP.
    assert_eq!(wifi.ip_mode, IpMode::Static);

    let scan = backend.scan_wifi("ether1").unwrap();
    assert_eq!(scan.len(), 2);
    assert_eq!(scan[0].essid, "Cafe Net");
    assert!(scan[0].connected);
    assert_eq!(scan[1].essid, "guest");
    assert_eq!(scan[1].security, WifiSecurity::Open);

    backend.trigger_scan("ether1").unwrap();
    assert_eq!(tree.read("ether1/wifictl"), "scan\n");
    tree.write("ether1/wifictl", "");
    backend
        .connect_wifi("ether1", "New Net", WifiSecurity::Wpa2, Some(&SecretString::new("p ss%1")))
        .unwrap();
    assert_eq!(
        tree.read("ether1/wifictl"),
        "connect essid=New%20Net security=wpa2 psk=p%20ss%251\n"
    );
    tree.write("ether1/wifictl", "");
    backend.disconnect_wifi("ether1").unwrap();
    assert_eq!(tree.read("ether1/wifictl"), "disconnect\n");
    tree.write("ether1/wifictl", "");
    backend.connect_wifi("ether1", "guest", WifiSecurity::Open, None).unwrap();
    assert_eq!(tree.read("ether1/wifictl"), "connect essid=guest security=open\n");

    assert!(backend.scan_wifi("ether9").is_err());
    assert!(backend.trigger_scan("ether9").is_err());
    assert!(backend.disconnect_wifi("ether9").is_err());
}

#[test]
fn live_net_backend_connect_does_not_spawn_dhcp_and_reads_linkgen_and_status() {
    let tree = TempTree::new("live-no-dhcp");
    tree.mkdir("ether1");
    tree.write("ether1/media", "wireless\n");
    tree.write("ether1/addr", "d8:3a:dd:11:22:33\n");
    tree.write("ether1/stats", "link: 1\n");
    tree.write("ether1/ifstats", "link: 1\nlinkgen: 7\n");
    tree.write(
        "ether1/wifistatus",
        "state=connected\nessid=home\nbssid=aa:bb:cc:dd:ee:01\nrssi=-50\nchannel=6\nsecurity=wpa2\nlink=up\n",
    );
    tree.write("ether1/wifictl", "");
    tree.write("ether1/wifiscan", "home\taa:bb:cc:dd:ee:01\t-50\t6\twpa2\t1\n");
    let state_dir = tree.path("state");
    let log_dir = tree.path("logs");
    let mut backend = LiveNetBackend::with_roots([tree.root_str()]).with_ipconfig(
        tree.path("no-such-ipconfig"),
        &state_dir,
        &log_dir,
        "testhost",
    );
    let adapters = backend.list_adapters().unwrap();
    assert_eq!(adapters[0].link_generation, Some(7));
    assert_eq!(adapters[0].dhcp, None);

    backend
        .connect_wifi("ether1", "home", WifiSecurity::Wpa2, Some(&SecretString::new("secret")))
        .unwrap();
    assert_eq!(
        tree.read("ether1/wifictl"),
        "connect essid=home security=wpa2 psk=secret\n"
    );
    // Connecting is association only: no DHCP child/log/status is created.
    assert!(!log_dir.exists());
    assert_eq!(backend.dhcp_status("ether1").unwrap(), None);

    tree.write(
        "state/ipconfig-ether1.status",
        "iface=ether1\nstate=bound\nlink_gen=7\nip=10.0.0.24\nmask=255.255.255.0\ngateway=10.0.0.1\nlease_secs=3600\nerror=\n",
    );
    let status = backend.dhcp_status("ether1").unwrap().unwrap();
    assert!(status.is_bound());
    assert_eq!(status.ip.as_deref(), Some("10.0.0.24"));
    assert_eq!(status.link_gen, Some(7));
    let adapters = backend.list_adapters().unwrap();
    assert_eq!(adapters[0].dhcp.as_ref().unwrap().state, "bound");

    let err = backend.start_ip_config("ether1", 1).unwrap_err();
    assert!(err.contains("ipconfig spawn"), "{err}");
    assert!(backend.start_ip_config("ether9", 1).unwrap_err().contains("no such interface"));

    // The declarative network hook's lifecycle daemon is adopted, not doubled.
    tree.write("state/ipconfig-ether1.lock", "pid=424242\n");
    let adopted_logs = tree.path("adopted-logs");
    let mut adopting = LiveNetBackend::with_roots([tree.root_str()]).with_ipconfig(
        tree.path("no-such-ipconfig"),
        &state_dir,
        &adopted_logs,
        "testhost",
    );
    adopting.start_ip_config("ether1", 2).unwrap();
    assert!(!adopted_logs.exists(), "adopted lifecycle must not spawn a competing child");
}

#[cfg(unix)]
#[test]
fn live_net_backend_start_ip_config_runs_long_lifecycle_redirects_log_and_reports_exit_failure() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let tree = TempTree::new("live-ipconfig");
    tree.mkdir("ether1");
    tree.write("ether1/media", "wireless\n");
    tree.write("ether1/addr", "d8:3a:dd:11:22:33\n");
    tree.write("ether1/stats", "link: 1\n");
    let script = tree.path("fake-ipconfig");
    fs::write(
        &script,
        "#!/bin/sh\nprintf 'fake-ipconfig %s\\n' \"$*\"\nexit 3\n",
    )
    .unwrap();
    let mut perms = fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script, perms).unwrap();
    let state_dir = tree.path("state");
    let log_dir = tree.path("logs");
    let mut backend = LiveNetBackend::with_roots([tree.root_str()])
        .with_ipconfig(&script, &state_dir, &log_dir, "testhost");
    backend.start_ip_config("ether1", 5).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut status = None;
    while Instant::now() < deadline {
        if let Some(found) = backend.dhcp_status("ether1").unwrap() {
            if found.error.as_deref().is_some_and(|e| e.contains("generation 5 exited with status 3")) {
                status = Some(found);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = status.expect("child exit failure surfaced by dhcp_status");
    assert_eq!(status.state, "error");
    assert!(
        status
            .error
            .as_deref()
            .unwrap()
            .contains("fake-ipconfig -L -6 -h testhost ether /net/ether1")
    );
    let log = tree.read("logs/netmgr-ipconfig-ether1.log");
    assert!(log.contains("starting ipconfig generation 5 for /net/ether1"));
    assert!(log.contains("fake-ipconfig -L -6 -h testhost ether /net/ether1"));
}

#[test]
fn ipconfig_status_parser_is_tolerant_and_distinguishes_bound_from_error() {
    let bound = parse_ipconfig_status(
        "iface=/net/ether1\nstate=bound\nlink_gen=4\nip=10.0.0.5\nmask=255.255.255.0\ngateway=10.0.0.1\nlease_secs=600\nerror=\n",
        "ether1",
    );
    assert_eq!(bound.iface.as_deref(), Some("/net/ether1"));
    assert_eq!(bound.state, "bound");
    assert_eq!(bound.link_gen, Some(4));
    assert_eq!(bound.ip.as_deref(), Some("10.0.0.5"));
    assert_eq!(bound.mask.as_deref(), Some("255.255.255.0"));
    assert_eq!(bound.gateway.as_deref(), Some("10.0.0.1"));
    assert_eq!(bound.lease_secs, Some(600));
    assert!(bound.is_bound());
    assert!(!bound.is_error());

    let garbage = parse_ipconfig_status(
        "not a key value line\nstate=\nlink_gen=bad\nlease_secs=x\nunknown=ignored\n",
        "ether1",
    );
    assert_eq!(garbage.state, "unknown");
    assert!(garbage.link_gen.is_none());
    assert_eq!(garbage.lease_secs, None);
    assert!(!garbage.is_bound());

    let failed = parse_ipconfig_status("iface=ether1\nstate=error\nerror=DORA timeout\n", "ether1");
    assert!(failed.is_error());
    assert!(!failed.is_bound());
    assert_eq!(failed.error.as_deref(), Some("DORA timeout"));
    assert!(failed.summary().contains("DORA timeout"));

    let stale = parse_ipconfig_status("iface=ether0\nstate=bound\nip=10.0.0.2\n", "ether1");
    assert!(!stale.is_bound());
    assert!(stale.error.as_deref().unwrap().contains("does not match ether1"));
}

#[test]
fn live_net_backend_tolerates_fallback_root_and_limits_to_four_adapters() {
    let first = TempTree::new("live-first");
    let second = TempTree::new("live-second");
    // ether0 absent from first; ether1 and ether4 live only in second.
    first.mkdir("ipifc");
    second.mkdir("ether1");
    second.write("ether1/media", "wired\n");
    second.write("ether1/addr", "aabbccddeeff");
    second.write("ether1/stats", "link: 0\n");
    second.write("ether1/wifistatus", "ignored\n");
    for index in [0, 2, 3, 4] {
        let dir = format!("ether{index}");
        second.mkdir(&dir);
        second.write(&format!("{dir}/media"), "wired\n");
        second.write(&format!("{dir}/addr"), "aabbccddeeff");
        second.write(&format!("{dir}/stats"), "link: 1\nmbps: 100\n");
    }
    let mut backend = LiveNetBackend::with_roots([first.root_str(), second.root_str()]);
    let adapters = backend.list_adapters().unwrap();
    let names: Vec<&str> = adapters.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, vec!["ether0", "ether1", "ether2", "ether3"]);
    assert!(!adapters[1].link_up);
}

#[test]
fn live_net_backend_handles_missing_wifistatus_and_bad_wifistatus_gracefully() {
    let tree = TempTree::new("live-wifi-defaults");
    tree.mkdir("ether1");
    tree.write("ether1/media", "wireless\n");
    tree.write("ether1/addr", "aabbccddeeff");
    tree.write("ether1/stats", "link: 0\n");
    tree.write("ether1/wifistatus", "garbage\n");
    let mut backend = LiveNetBackend::with_roots([tree.root_str()]);
    let adapters = backend.list_adapters().unwrap();
    assert_eq!(adapters.len(), 1);
    let wifi = &adapters[0];
    assert!(!wifi.link_up);
    assert_eq!(wifi.wifi_state, Some(WifiState::Disconnected));
    assert_eq!(wifi.essid, None);
    assert_eq!(wifi.security, Some(WifiSecurity::Open));
    // Missing wifiscan is an error, but an empty wifiscan is an empty list.
    assert!(backend.scan_wifi("ether1").is_err());
    tree.write("ether1/wifiscan", "");
    assert_eq!(backend.scan_wifi("ether1").unwrap().len(), 0);
}

#[test]
fn live_net_backend_empty_roots_yield_no_adapters() {
    let tree = TempTree::new("live-empty");
    let mut backend = LiveNetBackend::with_roots([tree.root_str()]);
    assert!(backend.list_adapters().unwrap().is_empty());
}

#[test]
fn ether_stats_and_mac_normalization_parse_netif_formats() {
    let stats = parse_ether_stats("in: 5\nlink: 1\nout: 7\nmbps: 1000\naddr: 001122334455\n");
    assert_eq!(stats.link_up, Some(true));
    assert_eq!(stats.speed_mbps, Some(1000));
    assert_eq!(stats.addr.as_deref(), Some("001122334455"));
    let down = parse_ether_stats("link: 0\n");
    assert_eq!(down.link_up, Some(false));
    assert_eq!(normalize_mac("001B213C4D5E"), "00:1b:21:3c:4d:5e");
    assert_eq!(normalize_mac("AA:BB:CC:DD:EE:FF\n"), "aa:bb:cc:dd:ee:ff");
    assert_eq!(normalize_mac("nonsense"), "nonsense");
}

#[test]
fn ipifc_route_and_ndb_parsers_handle_empty_and_populated_records() {
    let unbound = parse_ipifc_status("device  maxtu 0 sendra 0 recvra 0\n\n");
    assert_eq!(unbound.device, None);
    assert!(unbound.addrs.is_empty());

    let status =
        parse_ipifc_status(&status_text("/net/ether0", &[("10.0.0.5", "255.0.0.0", "10.0.0.0")]));
    assert_eq!(status.device.as_deref(), Some("/net/ether0"));
    assert_eq!(status.addrs.len(), 1);
    assert_eq!(status.addrs[0].local, "10.0.0.5");
    assert_eq!(status.addrs[0].mask, "255.0.0.0");
    assert_eq!(status.addrs[0].remote, "10.0.0.0");

    assert_eq!(
        parse_ipifc_local("10.0.0.5 -> 10.0.0.5 255.255.255.255\n"),
        vec!["10.0.0.5".to_string()]
    );
    assert!(parse_ipifc_local("").is_empty());

    let routes = parse_iproute(
        "0.0.0.0         0.0.0.0         10.0.0.1        4iu  none       2\n\
         ::              ::              2001:db8::1     6i u none       -\n",
    );
    assert_eq!(routes.len(), 2);
    assert_eq!(routes[0].target, "0.0.0.0");
    assert_eq!(routes[0].gateway, "10.0.0.1");
    assert_eq!(routes[0].ifc, Some(2));
    assert_eq!(routes[1].ifc, None);

    let records =
        parse_ndb("# comment\n\nip=10.0.0.5 sys=r9 dns=10.0.0.53 dns=10.0.0.54 mode=dhcp\n");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].get("ip"), Some("10.0.0.5"));
    assert_eq!(records[0].get_all("dns"), vec!["10.0.0.53", "10.0.0.54"]);
    assert_eq!(records[0].get("mode"), Some("dhcp"));

    assert_eq!(parse_ip_mode_hint("ether0 dhcp\n", "ether0", Some("10.0.0.5")), Some(IpMode::Dhcp));
    assert_eq!(parse_ip_mode_hint("mode=static\n", "ether1", None), Some(IpMode::Static));
    assert_eq!(parse_ip_mode_hint("ether2 dhcp\n", "ether0", None), None);
    assert_eq!(parse_ip_mode_hint("", "ether0", None), None);

    let status = parse_ipifc_status(&status_text(
        "/net/ether0",
        &[("10.0.0.5", "255.255.255.0", "0.0.0.0"), ("2001:db8::5", "ffff:ffff:ffff:ffff::", "::")],
    ));
    let details = build_ip_details(&status, Some(2), &routes, &records, None);
    assert_eq!(details.ipv4.as_deref(), Some("10.0.0.5"));
    assert_eq!(details.ipv6.as_deref(), Some("2001:db8::5"));
    assert_eq!(details.netmask.as_deref(), Some("255.255.255.0"));
    assert_eq!(details.gateway.as_deref(), Some("10.0.0.1"));
    assert_eq!(details.dns, vec!["10.0.0.53", "10.0.0.54"]);
    assert_eq!(details.ip_mode, IpMode::Dhcp);
    assert_eq!(details.conv, Some(2));

    let no_record = build_ip_details(&status, Some(2), &routes, &[], None);
    assert_eq!(no_record.ip_mode, IpMode::Static);
    assert_eq!(no_record.dns.len(), 0);
}

#[test]
fn live_factotum_backend_reads_masked_ctl_and_writes_store_forget_lines() {
    let tree = TempTree::new("live-fact");
    let ctl = tree.path("ctl");
    let rpc = tree.path("rpc");
    tree.write(
        "ctl",
        "key proto=pass service=wifi essid='Cafe Net' user=wifi !password?\n\
         key proto=pass service=wifi essid=home user=wifi !password?\n",
    );
    tree.write("rpc", "");

    let mut backend = LiveFactotumBackend::with_paths(&ctl, &rpc);
    assert_eq!(backend.list_saved().unwrap(), vec!["Cafe Net".to_string(), "home".to_string()]);

    // Retrieve against a plain file fails cleanly (no interactive RPC server).
    assert!(backend.retrieve("home").is_err());

    // Store writes the exact Contract B tuple.
    tree.write("ctl", "");
    backend.store("Cafe 'Net' 50%", &SecretString::new("s p% 'q'")).unwrap();
    assert_eq!(
        tree.read("ctl"),
        "key proto=pass service=wifi essid='Cafe ''Net'' 50%' user=wifi !password='s p% ''q'''\n"
    );

    // Invalid values are rejected before any write.
    tree.write("ctl", "");
    assert!(backend.store("bad\nssid", &SecretString::new("secret")).is_err());
    assert!(backend.store("ssid", &SecretString::new("bad\u{7f}")).is_err());
    assert_eq!(tree.read("ctl"), "");

    // Forget writes the exact delkey line.
    backend.forget("Cafe 'Net' 50%").unwrap();
    assert_eq!(tree.read("ctl"), "delkey proto=pass service=wifi essid='Cafe ''Net'' 50%'\n");

    // Missing ctl/rpc paths error without panicking.
    let missing = LiveFactotumBackend::with_paths(tree.path("absent-ctl"), tree.path("absent-rpc"));
    let mut missing = missing;
    assert!(missing.list_saved().is_err());
    assert!(missing.retrieve("home").is_err());
    assert!(missing.store("home", &SecretString::new("x")).is_err());
    assert!(missing.forget("home").is_err());
}

#[test]
fn mock_net_backend_connect_disconnect_and_failures() {
    let mut adapter = Adapter::new("ether1", Media::Wireless);
    adapter.link_up = false;
    let mut net = MockNetBackend::with_adapters(vec![adapter]);
    net.set_networks(
        "ether1",
        vec![
            netmgr::ScanEntry {
                essid: "Cafe Net".to_string(),
                bssid: "aa:bb:cc:dd:ee:01".to_string(),
                rssi: -63,
                channel: 11,
                security: WifiSecurity::Wpa2,
                connected: false,
            },
            netmgr::ScanEntry {
                essid: "guest".to_string(),
                bssid: "aa:bb:cc:dd:ee:02".to_string(),
                rssi: -75,
                channel: 1,
                security: WifiSecurity::Open,
                connected: false,
            },
        ],
    );
    let secret = SecretString::new("hunter2");
    net.connect_wifi("ether1", "Cafe Net", WifiSecurity::Wpa2, Some(&secret)).unwrap();
    assert_eq!(net.connect_calls.len(), 1);
    assert_eq!(net.connect_calls.last().unwrap().psk(), Some("hunter2"));
    let adapters = net.list_adapters().unwrap();
    assert!(adapters[0].link_up);
    assert_eq!(adapters[0].essid.as_deref(), Some("Cafe Net"));
    assert_eq!(adapters[0].security, Some(WifiSecurity::Wpa2));
    assert_eq!(adapters[0].rssi, Some(-63));
    assert_eq!(adapters[0].channel, Some(11));
    let scan = net.scan_wifi("ether1").unwrap();
    assert!(scan[0].connected);
    assert!(!scan[1].connected);

    net.fail_connect_for.insert("Cafe Net".to_string(), "denied".to_string());
    let err =
        net.connect_wifi("ether1", "Cafe Net", WifiSecurity::Wpa2, Some(&secret)).unwrap_err();
    assert_eq!(err, "denied");
    assert!(!net.list_adapters().unwrap()[0].link_up);
    assert!(net.scan_wifi("ether1").unwrap().iter().all(|e| !e.connected));

    net.fail_connect_for.clear();
    net.connect_wifi("ether1", "guest", WifiSecurity::Open, None).unwrap();
    assert_eq!(net.connect_calls.last().unwrap().psk(), None);
    net.disconnect_wifi("ether1").unwrap();
    assert_eq!(net.disconnect_calls, vec!["ether1".to_string()]);
    let adapters = net.list_adapters().unwrap();
    assert!(!adapters[0].link_up);
    assert_eq!(adapters[0].essid, None);
    assert_eq!(adapters[0].security, None);

    net.fail_disconnect = Some("not connected".to_string());
    assert!(net.disconnect_wifi("ether1").is_err());

    net.fail_trigger_scan.insert("ether1".to_string(), "busy".to_string());
    assert!(net.trigger_scan("ether1").is_err());
    net.fail_scan.insert("ether1".to_string(), "scan failed".to_string());
    assert!(net.scan_wifi("ether1").is_err());
    net.start_ip_config("ether1", 3).unwrap();
    net.start_ip_config("ether1", 4).unwrap();
    assert_eq!(
        net.start_ip_config_calls,
        vec![("ether1".to_string(), 3), ("ether1".to_string(), 4)]
    );
    net.fail_start_ip_config = Some("spawn denied".to_string());
    assert_eq!(net.start_ip_config("ether1", 5).unwrap_err(), "spawn denied");
    net.fail_start_ip_config = None;
    assert!(net.start_ip_config("ether9", 6).is_err());
    let mut bound = DhcpStatus::default();
    bound.iface = Some("ether1".to_string());
    bound.state = "bound".to_string();
    bound.ip = Some("10.0.0.24".to_string());
    net.dhcp_statuses.insert("ether1".to_string(), bound.clone());
    assert_eq!(net.dhcp_status("ether1").unwrap(), Some(bound));
    assert_eq!(net.dhcp_status("ether9").unwrap(), None);
    net.fail_dhcp_status.insert("ether1".to_string(), "status read failed".to_string());
    assert_eq!(net.dhcp_status("ether1").unwrap_err(), "status read failed");
    net.fail_dhcp_status.clear();
    net.fail_list_adapters = Some("no interfaces".to_string());
    assert!(net.list_adapters().is_err());
    let calls: &[ConnectCall] = &net.connect_calls;
    assert!(calls.iter().any(|c| c.essid == "guest"));
}

#[test]
fn mock_factotum_backend_store_retrieve_forget_and_failures() {
    let mut fact = MockFactotumBackend::new();
    assert!(fact.list_saved().unwrap().is_empty());
    assert!(fact.retrieve("missing").is_err());
    assert!(fact.forget("missing").is_err());

    let secret = SecretString::new("s3cret");
    fact.store("Cafe Net", &secret).unwrap();
    assert_eq!(fact.list_saved().unwrap(), vec!["Cafe Net".to_string()]);
    assert_eq!(fact.retrieve("Cafe Net").unwrap().expose(), "s3cret");
    assert_eq!(fact.secret_for("Cafe Net"), Some("s3cret"));
    assert!(fact.store("bad\nssid", &secret).is_err());
    assert!(fact.store("ok", &SecretString::new("bad\u{7f}")).is_err());

    fact.fail_retrieve = Some("rpc refused".to_string());
    assert_eq!(fact.retrieve("Cafe Net").unwrap_err(), "rpc refused");
    fact.fail_retrieve = None;
    fact.fail_list = Some("no ctl".to_string());
    assert!(fact.list_saved().is_err());
    fact.fail_list = None;
    fact.fail_store = Some("full".to_string());
    assert!(fact.store("new", &secret).is_err());
    fact.fail_store = None;
    fact.fail_forget = Some("denied".to_string());
    assert!(fact.forget("Cafe Net").is_err());
    fact.fail_forget = None;
    fact.forget("Cafe Net").unwrap();
    assert_eq!(fact.secret_for("Cafe Net"), None);
}

#[test]
fn secret_string_masks_debug_and_supports_char_editing() {
    let mut secret = SecretString::new("");
    assert!(secret.is_empty());
    assert_eq!(format!("{secret:?}"), "SecretString(***)");
    secret.push_char('a');
    secret.push_char('\u{00e9}');
    secret.push_char('\u{2603}');
    assert_eq!(secret.char_count(), 3);
    assert_eq!(secret.expose(), "a\u{00e9}\u{2603}");
    assert_eq!(secret.masked(), "***");
    assert!(!format!("{secret:?}").contains('a'));
    secret.pop_char();
    assert_eq!(secret.expose(), "a\u{00e9}");
    secret.pop_char();
    assert_eq!(secret.expose(), "a");
    secret.pop_char();
    assert!(secret.is_empty());
    let cloned = secret.clone();
    assert_eq!(cloned.expose(), secret.expose());
}

#[test]
fn poll_snapshot_scans_only_wireless_adapters_and_keeps_errors() {
    let mut wired = Adapter::new("ether0", Media::Wired);
    wired.link_up = true;
    let mut wifi = Adapter::new("ether1", Media::Wireless);
    wifi.link_up = true;
    let mut net = MockNetBackend::with_adapters(vec![wired, wifi]);
    net.set_networks(
        "ether1",
        vec![netmgr::ScanEntry {
            essid: "home".to_string(),
            bssid: "aa:bb:cc:dd:ee:01".to_string(),
            rssi: -50,
            channel: 6,
            security: WifiSecurity::Open,
            connected: true,
        }],
    );
    let mut fact = MockFactotumBackend::new();
    fact.save_credential("home", "pw");
    let snapshot = poll_snapshot(&mut net, &mut fact);
    assert!(snapshot.adapters.is_ok());
    assert_eq!(net.scan_calls, vec!["ether1".to_string()]);
    assert_eq!(snapshot.scans.len(), 1);
    assert!(snapshot.scans["ether1"].as_ref().unwrap().len() == 1);
    assert_eq!(snapshot.saved.unwrap(), vec!["home".to_string()]);

    net.fail_list_adapters = Some("gone".to_string());
    net.scan_calls.clear();
    let snapshot = poll_snapshot(&mut net, &mut fact);
    assert!(snapshot.adapters.is_err());
    assert!(snapshot.scans.is_empty());
    assert!(net.scan_calls.is_empty());

    fact.fail_list = Some("ctl failed".to_string());
    net.fail_list_adapters = None;
    let snapshot = poll_snapshot(&mut net, &mut fact);
    assert!(snapshot.saved.is_err());
}
