use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use inst::network::{
    AppliedInterface, ConnectivityTarget, DhcpStatus, InterfaceStatus, IpMode, LiveNetwork, Media,
    MockNetwork, NetworkBackend, NetworkConfig, RoutePrecedence, SecretString, WifiNetwork,
    WifiSecurity, WifiSettings, WifiState, apply_network, apply_wifi, check_connectivity,
    scan_networks,
};
use r9_nixcfg::schema::{Ipv4Config, NodeSpec};
use r9_nixcfg::{MemoryLoader, evaluate_node_config};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    root: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("r9-inst-net-{label}-{}-{id}", std::process::id()));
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
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn bound_dhcp(ip: &str, gateway: &str) -> DhcpStatus {
    DhcpStatus {
        iface: Some("ether0".to_owned()),
        state: "bound".to_owned(),
        link_gen: Some(1),
        ip: Some(ip.to_owned()),
        mask: Some("255.255.255.0".to_owned()),
        gateway: Some(gateway.to_owned()),
        lease_secs: Some(3600),
        error: None,
    }
}

fn wired_status(name: &str, up: bool) -> InterfaceStatus {
    let mut status = InterfaceStatus::new(name, Media::Wired);
    status.mac = "00:1b:21:3c:4d:5e".to_owned();
    status.link_up = up;
    status.associated = up;
    status
}

fn wireless_status(name: &str, associated: bool) -> InterfaceStatus {
    let mut status = InterfaceStatus::new(name, Media::Wireless);
    status.mac = "d8:3a:dd:11:22:33".to_owned();
    status.link_up = associated;
    status.associated = associated;
    status.wifi_state =
        Some(if associated { WifiState::Connected } else { WifiState::Disconnected });
    status.essid = if associated { Some("Lab Net".to_owned()) } else { None };
    status.security = Some(WifiSecurity::Wpa2);
    status
}

fn wired_ready(name: &str) -> InterfaceStatus {
    let mut status = wired_status(name, true);
    status.ipv4 = Some("10.0.0.2".to_owned());
    status.netmask = Some("255.255.255.0".to_owned());
    status.gateway = Some("10.0.0.1".to_owned());
    status.dns = vec!["10.0.0.53".to_owned()];
    status.ip_mode = IpMode::Dhcp;
    status.dhcp = Some(bound_dhcp("10.0.0.2", "10.0.0.1"));
    status
}

fn wireless_ready(name: &str) -> InterfaceStatus {
    let mut status = wireless_status(name, true);
    status.ipv4 = Some("10.0.0.24".to_owned());
    status.netmask = Some("255.255.255.0".to_owned());
    status.gateway = Some("10.0.0.1".to_owned());
    status.dns = vec!["10.0.0.53".to_owned()];
    status.ip_mode = IpMode::Dhcp;
    status.dhcp = Some(bound_dhcp("10.0.0.24", "10.0.0.1"));
    status
}

fn minimal_node_spec() -> NodeSpec {
    let config = r#"
        { ... }:
        {
          networking = { sysname = "net01"; domain = "acme.r9"; };
          mesh.authority = {
            enable = true;
            mode = "standalone";
            rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
          };
          boot.initrd.packages = [ "boot" "fossilsrv" ];
          programs.git.enable = false;
          services.cpu.enable = false;
          services.cpu.migration.enable = false;
          services.desktop.enable = false;
          services.fossil.enable = false;
          services.venti.enable = false;
          system.stateVersion = "2026.12";
        }
    "#;
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/configuration.nix", config);
    evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64")
        .expect("minimal spec evaluates")
        .spec
}

#[test]
fn wired_and_wireless_dhcpv4_coexist_with_per_nic_ipv6_slaac_and_nix_view() {
    let mut config = NetworkConfig::new();
    config.add_dhcp_interface("ether0", Some("001b213c4d5e".to_owned()), Media::Wired).unwrap();
    config
        .add_dhcp_interface("ether1", Some("d8:3a:dd:11:22:33".to_owned()), Media::Wireless)
        .unwrap();
    config.set_nameservers(vec!["10.0.0.53".to_owned()]).unwrap();
    config.set_wifi("ether1", WifiSettings::wpa2("Lab Net", "wifi-secret-pw").unwrap()).unwrap();
    assert_eq!(config.interfaces["ether0"].mac.as_deref(), Some("00:1b:21:3c:4d:5e"));
    assert!(matches!(config.interfaces["ether0"].ipv4, Ipv4Config::Mode(ref m) if m == "dhcp"));
    assert!(config.interfaces["ether0"].ipv6_link_local);
    assert_eq!(config.route_order(), vec!["ether0".to_owned(), "ether1".to_owned()]);
    config.validate_string().unwrap();

    let mut mock = MockNetwork::with_interfaces(vec![
        wired_status("ether0", true),
        wireless_status("ether1", false),
    ]);
    let report = apply_network(&config, &mut mock).expect("apply succeeds");
    assert_eq!(report.route_order, vec!["ether0".to_owned(), "ether1".to_owned()]);
    assert!(report.awaiting_association.is_empty());
    assert!(report.awaiting_link.is_empty());
    assert_eq!(report.applied.len(), 2);
    assert_eq!(report.applied[0].interface, "ether0");
    assert_eq!(report.applied[0].ipv4_mode, "dhcp");
    assert!(report.applied[0].ipv6_slaac);
    assert_eq!(report.applied[1].interface, "ether1");
    assert!(report.applied[1].ipv6_slaac);
    assert_eq!(mock.dhcp_calls, vec![("ether0".to_owned(), true), ("ether1".to_owned(), true)]);
    assert_eq!(mock.route_order_calls.last().unwrap(), &report.route_order);
    // Secret went to factotum and wifictl connection, not Nix.
    assert_eq!(mock.stored_credentials["Lab Net"].expose(), "wifi-secret-pw");
    assert_eq!(mock.connect_calls.len(), 1);
    assert_eq!(mock.connect_calls[0].interface, "ether1");
    assert_eq!(mock.connect_calls[0].ssid, "Lab Net");
    assert_eq!(mock.connect_calls[0].security, WifiSecurity::Wpa2);
    assert_eq!(mock.connect_calls[0].password.as_ref().unwrap().expose(), "wifi-secret-pw");

    // Nix-visible projection contains no Wi-Fi credential or password field.
    let view = config.nix_view();
    assert!(view.dhcp_enable);
    assert!(view.ipv6_slaac);
    assert_eq!(view.nameservers, vec!["10.0.0.53".to_owned()]);
    assert_eq!(view.interfaces.len(), 2);
    let view_debug = format!("{view:?}");
    assert!(!view_debug.contains("wifi-secret-pw"));
    assert!(!view_debug.contains("Lab Net"));
    let mut spec = minimal_node_spec();
    config.apply_to_node_spec(&mut spec).unwrap();
    assert_eq!(spec.interfaces, config.interfaces);
    assert_eq!(spec.nameservers, config.nameservers);
    assert!(spec.dhcp_enable);
    assert!(spec.ipv6_slaac);
    let emitted = r9_nixcfg::emit_configuration_nix(&spec);
    assert!(!emitted.contains("wifi-secret-pw"));
    assert!(!emitted.contains("Lab Net"));
    assert!(emitted.contains("ether0"));
    assert!(emitted.contains("ether1"));
    assert!(emitted.contains("nameservers"));

    // Per-NIC IPv6 SLAAC/RA: disabling ipv6LinkLocal on one NIC drops -6
    // only for that NIC; no stateful DHCPv6 mode exists.
    config.set_ipv6_link_local("ether1", false).unwrap();
    let mut mock =
        MockNetwork::with_interfaces(vec![wired_status("ether0", true), wireless_ready("ether1")]);
    apply_network(&config, &mut mock).unwrap();
    assert_eq!(mock.dhcp_calls, vec![("ether0".to_owned(), true), ("ether1".to_owned(), false)]);

    // IPv6-only (Mode "none" + SLAAC/RA) never starts DHCPv4.
    let mut v6_only = NetworkConfig::new();
    v6_only.add_dhcp_interface("ether2", None, Media::Wired).unwrap();
    v6_only.set_ipv4("ether2", Ipv4Config::Mode("none".to_owned())).unwrap();
    let mut mock = MockNetwork::with_interfaces(vec![wired_status("ether2", true)]);
    let report = apply_network(&v6_only, &mut mock).unwrap();
    assert!(mock.dhcp_calls.is_empty());
    assert_eq!(mock.ipv6_calls, vec!["ether2".to_owned()]);
    assert!(report.applied[0].ipv6_slaac);

    v6_only.ipv6_slaac = false;
    let mut mock = MockNetwork::with_interfaces(vec![wired_status("ether2", true)]);
    apply_network(&v6_only, &mut mock).unwrap();
    assert!(mock.dhcp_calls.is_empty());
    assert!(mock.ipv6_calls.is_empty());
}

#[test]
fn static_config_route_precedence_and_validation() {
    let mut config = NetworkConfig::new();
    config
        .add_dhcp_interface("ether0", Some("00:1b:21:3c:4d:5e".to_owned()), Media::Wired)
        .unwrap();
    config.add_dhcp_interface("ether1", None, Media::Wireless).unwrap();
    config.set_static_v4("ether0", "10.20.0.2/24", Some("10.20.0.1")).unwrap();
    config.set_static_v4("ether1", "192.168.10.5/24", None).unwrap();
    config.set_ipv6_link_local("ether1", false).unwrap();
    config.set_nameservers(vec!["10.20.0.53".to_owned(), "2001:db8::53".to_owned()]).unwrap();
    config.route_precedence = RoutePrecedence::WiredFirst;
    assert_eq!(config.route_order(), vec!["ether0".to_owned(), "ether1".to_owned()]);
    config.route_precedence = RoutePrecedence::WirelessFirst;
    assert_eq!(config.route_order(), vec!["ether1".to_owned(), "ether0".to_owned()]);
    config.route_precedence = RoutePrecedence::Explicit(vec!["ether1".to_owned()]);
    assert_eq!(config.route_order(), vec!["ether1".to_owned(), "ether0".to_owned()]);
    config.validate_string().unwrap();

    let mut mock =
        MockNetwork::with_interfaces(vec![wired_status("ether0", true), wireless_ready("ether1")]);
    let report = apply_network(&config, &mut mock).expect("static apply");
    assert_eq!(report.route_order, vec!["ether1".to_owned(), "ether0".to_owned()]);
    assert_eq!(mock.static_calls.len(), 2);
    assert_eq!(mock.static_calls[0].interface, "ether1");
    assert_eq!(mock.static_calls[0].address_cidr, "192.168.10.5/24");
    assert_eq!(mock.static_calls[0].gateway, None);
    assert_eq!(mock.static_calls[1].interface, "ether0");
    assert_eq!(mock.static_calls[1].address_cidr, "10.20.0.2/24");
    assert_eq!(mock.static_calls[1].gateway.as_deref(), Some("10.20.0.1"));
    assert!(mock.static_calls[1].ipv6_slaac);
    assert_eq!(mock.static_calls[1].dns, vec!["10.20.0.53".to_owned(), "2001:db8::53".to_owned()]);
    assert!(!mock.static_calls[0].ipv6_slaac, "ether1 per-NIC IPv6 disabled");
    assert_eq!(
        report.applied[0],
        AppliedInterface {
            interface: "ether1".to_owned(),
            media: Media::Wireless,
            ipv4_mode: "static 192.168.10.5/24".to_owned(),
            ipv6_slaac: false,
        }
    );

    // Invalid inputs fail validation with explicit details, never panicking.
    let mut bad = NetworkConfig::new();
    assert!(bad.add_dhcp_interface("eth0", None, Media::Wired).is_err());
    assert!(bad.add_dhcp_interface("ether9", None, Media::Wired).is_err());
    assert!(bad.add_dhcp_interface("ether0", Some("not-a-mac".to_owned()), Media::Wired).is_err());
    bad.add_dhcp_interface("ether0", None, Media::Wired).unwrap();
    assert!(bad.set_static_v4("ether0", "10.0.0.5", None).is_err());
    assert!(bad.set_static_v4("ether0", "10.0.0.5/33", None).is_err());
    assert!(bad.set_static_v4("ether0", "10.0.0.5/24", Some("bad-gateway")).is_err());
    assert!(bad.set_ipv4("ether0", Ipv4Config::Mode("dhcp6".to_owned())).is_err());
    assert!(bad.set_nameservers(vec!["not-an-ip".to_owned()]).is_err());
    assert!(bad.set_mesh_role("ether0", "bogus").is_err());
    assert!(bad.set_wifi("ether0", WifiSettings::wpa2("Lab", "secret").unwrap()).is_err());
    let mut bad_routes = NetworkConfig::new();
    bad_routes.add_dhcp_interface("ether0", None, Media::Wired).unwrap();
    bad_routes.route_precedence = RoutePrecedence::Explicit(vec!["ether3".to_owned()]);
    let errors = bad_routes.validate().unwrap_err();
    assert!(errors.iter().any(|e| e.contains("unknown interface 'ether3'")), "{errors:?}");
    bad_routes.route_precedence =
        RoutePrecedence::Explicit(vec!["ether0".to_owned(), "ether0".to_owned()]);
    let errors = bad_routes.validate().unwrap_err();
    assert!(errors.iter().any(|e| e.contains("repeats interface 'ether0'")), "{errors:?}");
}

#[test]
fn association_is_distinct_from_ip_and_connectivity_stages_fail_explicitly() {
    let mut config = NetworkConfig::new();
    config
        .add_dhcp_interface("ether0", Some("00:1b:21:3c:4d:5e".to_owned()), Media::Wired)
        .unwrap();
    config
        .add_dhcp_interface("ether1", Some("d8:3a:dd:11:22:33".to_owned()), Media::Wireless)
        .unwrap();
    config.set_nameservers(vec!["10.0.0.53".to_owned()]).unwrap();
    let target = ConnectivityTarget::new().with_dns_host("example.test");

    // Wired down; wireless associated but with no IP address/gateway.
    let mut mock = MockNetwork::with_interfaces(vec![
        wired_status("ether0", false),
        wireless_status("ether1", true),
    ]);
    let report = check_connectivity(&config, &mut mock, &target).unwrap();
    assert!(!report.ready);
    assert_eq!(report.selected_interface, None);
    let wired = report.interface("ether0").unwrap();
    assert!(wired.link.is_failed());
    assert!(wired.association.is_skipped());
    assert!(wired.address.is_skipped());
    let wifi = report.interface("ether1").unwrap();
    assert!(wifi.link.is_ok(), "{wifi:?}");
    assert!(wifi.association.is_ok(), "association must be visible: {wifi:?}");
    assert!(wifi.association.message().contains("Lab Net"));
    assert!(wifi.address.is_failed(), "association alone is not IP connectivity: {wifi:?}");
    assert!(wifi.gateway.is_failed());
    assert!(report.errors.iter().any(|e| e.contains("ether1: address:")), "{:?}", report.errors);
    assert!(report.errors.iter().any(|e| e.contains("no interface passed")));

    // DHCP not bound is reported as a failed address stage even if an address
    // is tentatively present.
    let mut pending_wifi = wireless_ready("ether1");
    pending_wifi.dhcp =
        Some(DhcpStatus { state: "discovering".to_owned(), ip: None, ..DhcpStatus::default() });
    let mut mock = MockNetwork::with_interfaces(vec![pending_wifi]);
    let report = check_connectivity(&config, &mut mock, &target).unwrap();
    assert!(!report.ready);
    let wifi = report.interface("ether1").unwrap();
    assert!(wifi.association.is_ok());
    assert!(wifi.address.is_failed());
    assert!(wifi.address.message().contains("DHCP not bound"), "{:?}", wifi.address);
    assert!(report.selected_interface.is_none());

    // Associated + bound address + gateway + DNS -> ready for wireless.
    let mut mock =
        MockNetwork::with_interfaces(vec![wired_status("ether0", false), wireless_ready("ether1")]);
    let report = check_connectivity(&config, &mut mock, &target).unwrap();
    assert!(report.ready, "{report:?}");
    assert_eq!(report.selected_interface.as_deref(), Some("ether1"));
    assert!(report.dns.is_ok());
    assert!(report.package_source.is_skipped());
    // Non-selected wired ether0 is down (reported explicitly) but the
    // preferred ready interface is wireless ether1.
    assert!(report.errors.iter().any(|e| e.contains("ether0: link: link down")));
    assert!(!report.errors.iter().any(|e| e.contains("ether1:")));

    // Gateway probe failure is explicit and blocks readiness.
    let mut mock = MockNetwork::with_interfaces(vec![wireless_ready("ether1")]);
    mock.fail_gateway = Some("gateway unreachable".to_owned());
    let report = check_connectivity(&config, &mut mock, &target).unwrap();
    assert!(!report.ready);
    assert!(report.interface("ether1").unwrap().gateway.is_failed());
    assert!(report.errors.iter().any(|e| e.contains("gateway unreachable")));

    // DNS probe failure.
    let mut mock = MockNetwork::with_interfaces(vec![wireless_ready("ether1")]);
    mock.fail_dns = Some("dns timeout".to_owned());
    let report = check_connectivity(&config, &mut mock, &target).unwrap();
    assert!(!report.ready);
    assert!(report.dns.is_failed());
    assert!(report.errors.iter().any(|e| e.contains("dns timeout")));

    // No DNS probe host is never treated as success.
    let mut mock = MockNetwork::with_interfaces(vec![wireless_ready("ether1")]);
    let report = check_connectivity(&config, &mut mock, &ConnectivityTarget::new()).unwrap();
    assert!(!report.ready);
    assert!(report.dns.is_failed());
    assert!(report.dns.message().contains("no DNS probe host"));

    // Selected remote package source failure is explicit.
    let source = inst::remote_pkg::PackageSource::remote("https://packages.example/r9");
    let mut mock = MockNetwork::with_interfaces(vec![wireless_ready("ether1")]);
    mock.package_source_result = Some(Err("source unreachable".to_owned()));
    let target2 = ConnectivityTarget::for_source(source);
    let report = check_connectivity(&config, &mut mock, &target2).unwrap();
    assert!(!report.ready);
    assert!(report.package_source.is_failed());
    assert!(report.errors.iter().any(|e| e.contains("source unreachable")));
    assert!(report.dns.is_ok(), "remote source host becomes DNS probe host");

    // Interface enumeration failure is explicit.
    let mut mock = MockNetwork::new();
    mock.fail_list = Some("bind #l failed".to_owned());
    let report = check_connectivity(&config, &mut mock, &target).unwrap();
    assert!(!report.ready);
    assert!(report.interface("ether0").unwrap().link.is_failed());
    assert!(report.errors.iter().any(|e| e.contains("enumeration failed")));

    // Static address mismatch is not reported ready.
    let mut config2 = NetworkConfig::new();
    config2.add_dhcp_interface("ether0", None, Media::Wired).unwrap();
    config2.set_static_v4("ether0", "10.0.0.9/24", Some("10.0.0.1")).unwrap();
    let mut status = wired_ready("ether0");
    status.ip_mode = IpMode::Static;
    let mut mock = MockNetwork::with_interfaces(vec![status]);
    let report = check_connectivity(&config2, &mut mock, &target).unwrap();
    assert!(!report.ready);
    assert!(report.interface("ether0").unwrap().address.is_failed());
    assert!(report.interface("ether0").unwrap().address.message().contains("does not match"));
}

#[test]
fn apply_waits_for_link_and_association_before_starting_host_config() {
    let mut config = NetworkConfig::new();
    config.add_dhcp_interface("ether0", None, Media::Wired).unwrap();
    config.add_dhcp_interface("ether1", None, Media::Wireless).unwrap();
    let mut mock = MockNetwork::with_interfaces(vec![
        wired_status("ether0", false),
        wireless_status("ether1", false),
    ]);
    let report = apply_network(&config, &mut mock).unwrap();
    assert_eq!(report.awaiting_link, vec!["ether0".to_owned()]);
    assert_eq!(report.awaiting_association, vec!["ether1".to_owned()]);
    assert!(mock.dhcp_calls.is_empty());
    assert!(mock.static_calls.is_empty());

    // Applying IP after association is explicit and idempotent.
    let mut ready = MockNetwork::with_interfaces(vec![wireless_ready("ether1")]);
    let applied = inst::network::apply_interface_ip_config(&config, "ether1", &mut ready).unwrap();
    assert_eq!(applied.interface, "ether1");
    assert_eq!(ready.dhcp_calls, vec![("ether1".to_owned(), true)]);
}

#[test]
fn wifi_secrets_are_masked_and_never_leak_in_errors_or_nix_config() {
    let secret_text = "super-secret-wifi-password";
    let settings = WifiSettings::wpa2("Lab Net", secret_text).unwrap();
    let debug = format!("{settings:?}");
    assert!(!debug.contains(secret_text), "Debug leaked secret: {debug}");
    assert!(debug.contains("***"));
    assert_eq!(settings.masked_password().unwrap(), "*".repeat(secret_text.len()));
    assert!(settings.password.is_some());

    let mut config = NetworkConfig::new();
    config.add_dhcp_interface("ether1", None, Media::Wireless).unwrap();
    config.set_wifi("ether1", settings).unwrap();
    let config_debug = format!("{config:?}");
    assert!(!config_debug.contains(secret_text), "config Debug leaked: {config_debug}");
    let nix_debug = format!("{:?}", config.nix_view());
    assert!(!nix_debug.contains(secret_text));
    let mut spec = minimal_node_spec();
    config.apply_to_node_spec(&mut spec).unwrap();
    assert!(!r9_nixcfg::emit_configuration_nix(&spec).contains(secret_text));

    // Validation errors and application failures never echo the password.
    let open_with_secret = WifiSettings::new("Open Net", WifiSecurity::Open, Some("hidden-pw"));
    let err = open_with_secret.unwrap_err();
    assert!(!err.contains("hidden-pw"), "{err}");
    let bad_ssid = WifiSettings::wpa2("", "hidden-pw").unwrap_err();
    assert!(!bad_ssid.contains("hidden-pw"), "{bad_ssid}");
    let control_pw = WifiSettings::wpa2("Lab", "bad\npassword").unwrap_err();
    assert!(!control_pw.contains("bad\npassword"), "{control_pw}");
    let mut mock = MockNetwork::with_interfaces(vec![wireless_status("ether1", false)]);
    mock.fail_connect = Some("association failed".to_owned());
    let err = apply_wifi(&mut mock, "ether1", &WifiSettings::wpa2("Lab Net", secret_text).unwrap())
        .unwrap_err();
    assert!(!err.contains(secret_text), "{err}");
    let mut mock = MockNetwork::with_interfaces(vec![wireless_status("ether1", false)]);
    apply_wifi(&mut mock, "ether1", &WifiSettings::wpa2("Lab Net", secret_text).unwrap()).unwrap();
    let call_debug = format!("{:?}", mock.connect_calls);
    assert!(!call_debug.contains(secret_text), "call Debug leaked secret: {call_debug}");

    // Scanning helpers: trigger + read scan entries with security metadata.
    let mut mock = MockNetwork::new();
    mock.scans.insert(
        "ether1".to_owned(),
        vec![WifiNetwork {
            essid: "Lab Net".to_owned(),
            bssid: "aa:bb:cc:dd:ee:ff".to_owned(),
            rssi: -55,
            channel: 6,
            security: WifiSecurity::Wpa2,
            connected: false,
        }],
    );
    let entries = scan_networks(&mut mock, "ether1", true).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].essid, "Lab Net");
    assert_eq!(entries[0].security, WifiSecurity::Wpa2);
    assert_eq!(mock.trigger_scan_calls, vec!["ether1".to_owned()]);
    assert_eq!(mock.scan_calls, vec!["ether1".to_owned()]);
}

#[test]
fn live_backend_uses_configurable_roots_factotum_wifictl_ipconfig_and_gateway() {
    let tree = TempDir::new("live");
    tree.write("net/ether0/media", "wired\n");
    tree.write("net/ether0/addr", "001b213c4d5e\n");
    tree.write("net/ether0/stats", "link: 1\nmbps: 1000\n");
    tree.write("net/ether0/ifstats", "link: 1\nlinkgen: 3\n");
    tree.write("net/ether1/media", "wireless\n");
    tree.write("net/ether1/addr", "d8:3a:dd:11:22:33\n");
    tree.write("net/ether1/stats", "link: 1\n");
    tree.write("net/ether1/ifstats", "link: 1\nlinkgen: 4\n");
    tree.write(
        "net/ether1/wifistatus",
        "state=connected\nessid=Lab%20Net\nbssid=aa:bb:cc:dd:ee:ff\nrssi=-55\nchannel=6\nsecurity=wpa2\nlink=up\n",
    );
    tree.write(
        "net/ether1/wifiscan",
        "Lab%20Net\taa:bb:cc:dd:ee:ff\t-55\t6\twpa2\t1\nguest\taa:bb:cc:dd:ee:01\t-72\t1\topen\t0\n",
    );
    tree.write("net/ether1/wifictl", "");
    tree.write(
        "net/ipifc/0/status",
        "device /net/ether0 maxtu 1500 sendra 0 recvra 0\n\t10.0.0.2 255.255.255.0 0.0.0.0 4294967295 4294967295\n",
    );
    tree.write(
        "net/ipifc/1/status",
        "device /net/ether1 maxtu 1500 sendra 0 recvra 0\n\t10.0.0.24 255.255.255.0 0.0.0.0 4294967295 4294967295\n",
    );
    tree.write("net/iproute", "0.0.0.0 0.0.0.0 10.0.0.1 4iu none 0\n");
    tree.write("net/ndb", "ip=10.0.0.2 sys=r9 dns=10.0.0.53\nip=10.0.0.24 sys=r9 dns=10.0.0.53\n");
    tree.write("net/ipconfig", "ether0 dhcp\n");
    tree.write("factotum/ctl", "");
    tree.write(
        "state/ipconfig-ether0.status",
        "iface=ether0\nstate=bound\nlink_gen=3\nip=10.0.0.2\nmask=255.255.255.0\ngateway=10.0.0.1\nlease_secs=3600\nerror=\n",
    );
    tree.write("state/ipconfig-ether1.status", "");
    tree.write("logs/.keep", "");

    let capture = tree.path("ipconfig-args.txt");
    let script = tree.path("fake-ipconfig");
    fs::write(
        &script,
        format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 0\n", capture.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
    }

    let mut live = LiveNetwork::new()
        .with_net_root(tree.path("net"))
        .with_factotum_paths(tree.path("factotum/ctl"), tree.path("factotum/rpc"))
        .with_ipconfig(&script, tree.path("state"), tree.path("logs"), "livehost");

    let adapters = live.list_interfaces().unwrap();
    assert_eq!(adapters.len(), 2);
    let wired = &adapters[0];
    assert_eq!(wired.name, "ether0");
    assert_eq!(wired.media, Media::Wired);
    assert_eq!(wired.mac, "00:1b:21:3c:4d:5e");
    assert!(wired.link_up);
    assert!(wired.is_associated());
    assert_eq!(wired.ipv4.as_deref(), Some("10.0.0.2"));
    assert_eq!(wired.gateway.as_deref(), Some("10.0.0.1"));
    assert_eq!(wired.dns, vec!["10.0.0.53".to_owned()]);
    assert_eq!(wired.ip_mode, IpMode::Dhcp);
    assert!(wired.dhcp.as_ref().unwrap().is_bound());
    let wireless = &adapters[1];
    assert_eq!(wireless.name, "ether1");
    assert_eq!(wireless.media, Media::Wireless);
    assert!(wireless.link_up);
    assert!(wireless.is_associated());
    assert_eq!(wireless.wifi_state, Some(WifiState::Connected));
    assert_eq!(wireless.essid.as_deref(), Some("Lab Net"));
    assert_eq!(wireless.security, Some(WifiSecurity::Wpa2));
    assert_eq!(wireless.rssi, Some(-55));
    assert_eq!(wireless.ipv4.as_deref(), Some("10.0.0.24"));

    // Scan trigger writes wifictl; scan reads wifiscan.
    let entries = scan_networks(&mut live, "ether1", true).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].essid, "Lab Net");
    assert_eq!(entries[1].essid, "guest");
    assert_eq!(entries[1].security, WifiSecurity::Open);
    assert_eq!(fs::read_to_string(tree.path("net/ether1/wifictl")).unwrap(), "scan\n");

    // Credential store writes the exact netmgr factotum ctl tuple; connect
    // writes the exact netmgr wifictl connect line.
    fs::write(tree.path("net/ether1/wifictl"), "").unwrap();
    let password = SecretString::new("p@ss word");
    live.store_wifi_credential("Lab Net", &password).unwrap();
    let ctl = fs::read_to_string(tree.path("factotum/ctl")).unwrap();
    assert_eq!(ctl, netmgr::wire::format_key_ctl_line("Lab Net", "p@ss word").unwrap());
    let settings = WifiSettings::new("Lab Net", WifiSecurity::Wpa2, Some("p@ss word")).unwrap();
    live.connect_wifi("ether1", &settings).unwrap();
    assert_eq!(
        fs::read_to_string(tree.path("net/ether1/wifictl")).unwrap(),
        netmgr::wire::format_wifictl_connect("Lab Net", WifiSecurity::Wpa2, Some("p@ss word"))
            .unwrap()
    );
    // No log output carries the secret.
    for dir in [tree.path("logs"), tree.path("state")] {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                if let Ok(text) = fs::read_to_string(entry.path()) {
                    assert!(!text.contains("p@ss word"), "secret leaked to {:?}", entry.path());
                }
            }
        }
    }

    // Static apply passes non-secret ipconfig args and writes DNS to ndb.
    live.apply_static_v4(
        "ether0",
        "10.20.0.2/24",
        Some("10.20.0.1"),
        true,
        &["10.20.0.53".to_owned()],
    )
    .unwrap();
    let captured = fs::read_to_string(&capture).unwrap();
    assert!(captured.contains("-6"), "{captured}");
    assert!(captured.contains("-x"), "{captured}");
    assert!(captured.contains("-g 10.20.0.1"), "{captured}");
    assert!(captured.contains("-h livehost"), "{captured}");
    assert!(captured.contains("ether /net/ether0 add 10.20.0.2 24"), "{captured}");
    assert!(!captured.contains("p@ss word"));
    let ndb = fs::read_to_string(tree.path("net/ndb")).unwrap();
    assert!(ndb.contains("ip=10.20.0.2 sys=livehost dns=10.20.0.53"), "{ndb}");

    live.apply_ipv6_slaac("ether0").unwrap();
    let captured = fs::read_to_string(&capture).unwrap();
    assert!(
        captured.lines().any(|line| line.contains("-6")
            && line.contains("ether /net/ether0")
            && !line.contains(" add ")),
        "{captured}"
    );

    // Gateway check parses /net/iproute.
    assert!(live.check_gateway("ether0", "10.0.0.1").is_ok());
    assert!(live.check_gateway("ether0", "10.0.0.254").is_err());

    // DHCP status reads the configured status dir.
    let status = live.dhcp_status("ether0").unwrap().unwrap();
    assert!(status.is_bound());
    assert_eq!(status.ip.as_deref(), Some("10.0.0.2"));

    // Missing ipconfig executable surfaces spawn failure, not silent success.
    let mut missing = LiveNetwork::new().with_net_root(tree.path("net")).with_ipconfig(
        tree.path("no-such-ipconfig"),
        tree.path("state"),
        tree.path("logs"),
        "livehost",
    );
    let error = missing.start_dhcp_v4("ether0", true).unwrap_err();
    assert!(error.contains("ipconfig spawn"), "{error}");

    // DNS check requires servers and resolves via the host resolver; local
    // package source probe checks index availability.
    assert!(live.check_dns("ether0", &["127.0.0.1".to_owned()], "localhost").is_ok());
    assert!(live.check_dns("ether0", &[], "localhost").is_err());
    let local = tree.path("local-source");
    fs::create_dir_all(&local).unwrap();
    fs::write(local.join("pkgs.idx"), "R9PKG01\n").unwrap();
    let source = inst::remote_pkg::PackageSource::local(&local);
    assert!(live.check_package_source(&source).is_ok());
    let missing_source = inst::remote_pkg::PackageSource::local(tree.path("missing-source"));
    assert!(live.check_package_source(&missing_source).is_err());
}

#[test]
fn live_backend_static_apply_runs_without_network_listener_or_secret_in_process_logs() {
    // The live backend never starts listeners; the DHCP lifecycle spawn only
    // carries non-secret host/interface arguments and logs contain no PSK.
    let tree = TempDir::new("live-spawn");
    tree.write("net/ether0/media", "wired\n");
    tree.write("net/ether0/addr", "001b213c4d5e\n");
    tree.write("net/ether0/stats", "link: 1\n");
    let log = tree.path("ipconfig-arg.log");
    let script = tree.path("ipconfig");
    fs::write(
        &script,
        format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 3\n", log.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
    }
    let mut live = LiveNetwork::new()
        .with_net_root(tree.path("net"))
        .with_factotum_paths(tree.path("factotum/ctl"), tree.path("factotum/rpc"))
        .with_ipconfig(&script, tree.path("state"), tree.path("logs"), "insthost");
    live.start_dhcp_v4("ether0", true).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut status = None;
    while std::time::Instant::now() < deadline {
        if let Some(found) = live.dhcp_status("ether0").unwrap()
            && found.error.is_some()
        {
            status = Some(found);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let status = status.expect("ipconfig exit failure surfaced");
    assert!(status.is_error());
    assert!(status.error.as_deref().unwrap().contains("status 3"));
    let args = fs::read_to_string(&log).unwrap_or_default();
    assert!(args.contains("-L"), "{args}");
    assert!(args.contains("-6"), "{args}");
    assert!(args.contains("-h insthost ether /net/ether0"), "{args}");
    let lifecycle_log = fs::read_to_string(tree.path("logs/netmgr-ipconfig-ether0.log")).unwrap();
    assert!(lifecycle_log.contains("starting ipconfig DHCPv4"));
    assert!(!lifecycle_log.contains("p@ss"));
}
