//! Host tests for the sticky Wi-Fi policy and serialized controller.

use std::collections::BTreeSet;

use netmgr::backend::{DhcpStatus, MockFactotumBackend, MockNetBackend};
use netmgr::policy::{
    CONNECT_TIMEOUT_MS, MAX_CONNECT_ATTEMPTS, SCAN_BACKOFF_INITIAL_MS, SCAN_SETTLE_MS,
    select_known_network,
};
use netmgr::{
    Action, Adapter, Controller, ManualCommand, Media, StickyWifiPolicy, WifiSecurity, WifiState,
};
use netmgr::wire::ScanEntry;

const ADAPTER: &str = "ether1";

fn entry(
    essid: &str,
    bssid: &str,
    rssi: i32,
    channel: u32,
    security: WifiSecurity,
) -> ScanEntry {
    ScanEntry {
        essid: essid.to_string(),
        bssid: bssid.to_string(),
        rssi,
        channel,
        security,
        connected: false,
    }
}

fn disconnected_wifi() -> Adapter {
    let mut adapter = Adapter::new(ADAPTER, Media::Wireless);
    adapter.mac = "d8:3a:dd:11:22:33".to_string();
    adapter.link_up = false;
    adapter.wifi_state = Some(WifiState::Disconnected);
    adapter.security = Some(WifiSecurity::Open);
    adapter
}

fn setup(
    networks: Vec<ScanEntry>,
    credentials: &[(&str, &str)],
) -> (Controller, MockNetBackend, MockFactotumBackend) {
    let mut net = MockNetBackend::with_adapters(vec![disconnected_wifi()]);
    net.set_networks(ADAPTER, networks);
    let mut fact = MockFactotumBackend::new();
    for (essid, secret) in credentials {
        fact.save_credential(essid, secret);
    }
    (Controller::new(), net, fact)
}

fn lose_connection(net: &mut MockNetBackend) {
    for adapter in &mut net.adapters {
        if adapter.name == ADAPTER {
            adapter.link_up = false;
            adapter.essid = None;
            adapter.bssid = None;
            adapter.security = Some(WifiSecurity::Open);
            adapter.rssi = None;
            adapter.channel = None;
            adapter.wifi_state = Some(WifiState::Disconnected);
        }
    }
    if let Some(entries) = net.networks.get_mut(ADAPTER) {
        for entry in entries {
            entry.connected = false;
        }
    }
}

fn connect_auto_and_settle(
    controller: &mut Controller,
    net: &mut MockNetBackend,
    fact: &mut MockFactotumBackend,
    now: &mut u64,
) {
    *now = 0;
    controller.tick(net, fact, *now);
    *now = SCAN_SETTLE_MS;
    controller.tick(net, fact, *now);
    *now += 1;
    controller.tick(net, fact, *now);
}

#[test]
fn select_known_network_chooses_strongest_saved_entry_per_ssid_and_ignores_unknown() {
    let saved = BTreeSet::from(["home".to_string(), "cafe".to_string()]);
    let entries = vec![
        entry("unknown open", "aa:bb:cc:dd:ee:00", -20, 1, WifiSecurity::Open),
        entry("unknown secure", "aa:bb:cc:dd:ee:01", -25, 6, WifiSecurity::Wpa2),
        entry("home", "aa:bb:cc:dd:ee:10", -60, 11, WifiSecurity::Wpa2),
        entry("home", "aa:bb:cc:dd:ee:11", -52, 6, WifiSecurity::Wpa2),
        entry("cafe", "aa:bb:cc:dd:ee:20", -55, 1, WifiSecurity::Wpa2),
    ];
    let selected = select_known_network(&entries, &saved).unwrap();
    assert_eq!(selected.essid, "home");
    assert_eq!(selected.bssid, "aa:bb:cc:dd:ee:11");
    assert_eq!(selected.rssi, -52);

    // Strongest entry per SSID is used before comparing SSIDs.
    let entries = vec![
        entry("home", "aa:bb:cc:dd:ee:10", -50, 11, WifiSecurity::Wpa2),
        entry("cafe", "aa:bb:cc:dd:ee:20", -45, 1, WifiSecurity::Wpa2),
    ];
    assert_eq!(select_known_network(&entries, &saved).unwrap().essid, "cafe");

    // Equal RSSI tie-breaks deterministically by BSSID then SSID/security/channel.
    let entries = vec![
        entry("cafe", "aa:bb:cc:dd:ee:30", -50, 1, WifiSecurity::Wpa2),
        entry("home", "aa:bb:cc:dd:ee:25", -50, 6, WifiSecurity::Wpa2),
    ];
    assert_eq!(select_known_network(&entries, &saved).unwrap().essid, "home");

    // Open SSIDs are never automatic candidates even if their name is saved.
    let open_only = vec![entry("home", "aa:bb:cc:dd:ee:40", -20, 1, WifiSecurity::Open)];
    assert!(select_known_network(&open_only, &saved).is_none());
}

#[test]
fn auto_policy_waits_for_credentials_then_scans_and_connects_strongest_known() {
    let networks = vec![
        entry("home", "aa:bb:cc:dd:ee:01", -70, 6, WifiSecurity::Wpa2),
        entry("cafe", "aa:bb:cc:dd:ee:02", -45, 11, WifiSecurity::Wpa2),
        entry("loud unknown", "aa:bb:cc:dd:ee:03", -20, 1, WifiSecurity::Open),
    ];
    let (mut controller, mut net, mut fact) = setup(networks, &[]);
    let mut now = 0;
    // No saved credentials: no scans and no connections.
    let events = controller.tick(&mut net, &mut fact, now);
    assert!(net.trigger_scan_calls.is_empty());
    assert!(net.connect_calls.is_empty());
    assert!(events.iter().any(|e| e.text.contains("waiting for factotum")));
    assert_eq!(controller.report().unwrap().phase, "waiting-for-credentials");

    fact.save_credential("home", "home-secret");
    fact.save_credential("cafe", "cafe-secret");
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.trigger_scan_calls, vec![ADAPTER.to_string()]);
    assert!(net.connect_calls.is_empty());
    // Routine cached polls during the settle window never trigger another scan.
    now = SCAN_SETTLE_MS / 2;
    controller.tick(&mut net, &mut fact, now);
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.trigger_scan_calls.len(), 1);
    assert!(net.scan_calls.len() >= 3);

    now = SCAN_SETTLE_MS;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.connect_calls.len(), 1);
    assert_eq!(net.connect_calls[0].essid, "cafe");
    assert_eq!(net.connect_calls[0].psk(), Some("cafe-secret"));
    assert_eq!(fact.retrieve_calls, vec!["cafe".to_string()]);
    assert!(net.start_ip_config_calls.is_empty());
    // Not connected yet in the pre-action snapshot.
    assert_eq!(controller.report().unwrap().phase, "connecting");

    now += 1;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(controller.report().unwrap().phase, "associated");
    assert_eq!(
        net.start_ip_config_calls,
        vec![(ADAPTER.to_string(), 1)]
    );
    assert_eq!(fact.retrieve_calls, vec!["cafe".to_string()]);
}

#[test]
fn sticky_policy_does_not_roam_when_another_known_ssid_is_stronger() {
    let networks = vec![entry("home", "aa:bb:cc:dd:ee:01", -70, 6, WifiSecurity::Wpa2)];
    let (mut controller, mut net, mut fact) = setup(networks, &[("home", "pw"), ("other", "pw2")]);
    let mut now = 0;
    connect_auto_and_settle(&mut controller, &mut net, &mut fact, &mut now);
    assert_eq!(net.connect_calls.len(), 1);
    assert_eq!(net.start_ip_config_calls.len(), 1);
    assert_eq!(net.start_ip_config_calls[0].1, 1);
    let scan_triggers = net.trigger_scan_calls.len();

    // A much stronger known SSID appears after association.
    net.set_networks(
        ADAPTER,
        vec![
            entry("home", "aa:bb:cc:dd:ee:01", -70, 6, WifiSecurity::Wpa2),
            entry("other", "aa:bb:cc:dd:ee:02", -25, 11, WifiSecurity::Wpa2),
        ],
    );
    for _ in 0..5 {
        now += 1000;
        controller.tick(&mut net, &mut fact, now);
    }
    assert_eq!(net.connect_calls.len(), 1);
    assert!(net.disconnect_calls.is_empty());
    assert_eq!(net.start_ip_config_calls.len(), 1);
    assert_eq!(net.trigger_scan_calls.len(), scan_triggers);
    assert_eq!(net.adapters[0].essid.as_deref(), Some("home"));
    assert!(controller.report().unwrap().associated);
}

#[test]
fn confirmed_loss_rescans_and_connects_best_remaining_known_ssid() {
    let networks = vec![
        entry("home", "aa:bb:cc:dd:ee:01", -40, 6, WifiSecurity::Wpa2),
        entry("cafe", "aa:bb:cc:dd:ee:02", -55, 11, WifiSecurity::Wpa2),
    ];
    let (mut controller, mut net, mut fact) = setup(networks, &[("home", "pw"), ("cafe", "pw2")]);
    let mut now = 0;
    connect_auto_and_settle(&mut controller, &mut net, &mut fact, &mut now);
    assert_eq!(net.connect_calls[0].essid, "home");
    assert_eq!(net.start_ip_config_calls.len(), 1);

    // Current AP disappears and the adapter reports confirmed disconnect.
    lose_connection(&mut net);
    net.set_networks(
        ADAPTER,
        vec![entry("cafe", "aa:bb:cc:dd:ee:02", -55, 11, WifiSecurity::Wpa2)],
    );
    let scan_before = net.trigger_scan_calls.len();
    controller.tick(&mut net, &mut fact, now + 100);
    assert_eq!(net.trigger_scan_calls.len(), scan_before + 1);
    assert!(!controller.report().unwrap().associated);
    now += 100 + SCAN_SETTLE_MS;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.connect_calls.len(), 2);
    assert_eq!(net.connect_calls[1].essid, "cafe");
    now += 1;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(
        net.start_ip_config_calls,
        vec![(ADAPTER.to_string(), 1), (ADAPTER.to_string(), 2)]
    );
    assert_eq!(controller.report().unwrap().essid.as_deref(), Some("cafe"));
}

#[test]
fn manual_connect_takes_precedence_and_retrieves_secret_just_in_time() {
    let networks = vec![
        entry("home", "aa:bb:cc:dd:ee:01", -40, 6, WifiSecurity::Wpa2),
        entry("cafe", "aa:bb:cc:dd:ee:02", -75, 11, WifiSecurity::Wpa2),
        entry("open", "aa:bb:cc:dd:ee:03", -50, 1, WifiSecurity::Open),
    ];
    let (mut controller, mut net, mut fact) =
        setup(networks, &[("home", "home-secret"), ("cafe", "cafe-secret")]);
    let mut now = 0;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.trigger_scan_calls.len(), 1);
    // No secret retrieved merely for scanning/selecting.
    assert!(fact.retrieve_calls.is_empty());

    let events = controller.apply_manual(
        ManualCommand::Connect {
            adapter: ADAPTER.to_string(),
            essid: "cafe".to_string(),
            security: WifiSecurity::Wpa2,
        },
        &mut net,
        &mut fact,
        now + 10,
    );
    assert_eq!(net.connect_calls.len(), 1);
    assert_eq!(net.connect_calls[0].essid, "cafe");
    assert_eq!(net.connect_calls[0].psk(), Some("cafe-secret"));
    assert_eq!(fact.retrieve_calls, vec!["cafe".to_string()]);
    assert!(!events.iter().any(|e| e.text.contains("cafe-secret")));

    now += 11;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(controller.report().unwrap().essid.as_deref(), Some("cafe"));
    assert_eq!(controller.report().unwrap().desired.as_deref(), Some("cafe"));
    assert!(controller.report().unwrap().desired_manual);
    assert_eq!(net.start_ip_config_calls.len(), 1);
    // Wait past the initial scan settle: manual choice stays sticky even though
    // "home" is stronger and known.
    now = SCAN_SETTLE_MS + 1000;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.connect_calls.len(), 1);
    assert_eq!(net.adapters[0].essid.as_deref(), Some("cafe"));

    // Manual open connect does not retrieve a secret.
    lose_connection(&mut net);
    controller.tick(&mut net, &mut fact, now);
    controller.apply_manual(
        ManualCommand::Connect {
            adapter: ADAPTER.to_string(),
            essid: "open".to_string(),
            security: WifiSecurity::Open,
        },
        &mut net,
        &mut fact,
        now + 10,
    );
    assert_eq!(net.connect_calls.last().unwrap().essid, "open");
    assert_eq!(net.connect_calls.last().unwrap().psk(), None);
    assert_eq!(fact.retrieve_calls, vec!["cafe".to_string()]);
}

#[test]
fn manual_disconnect_suppresses_automation_until_explicit_reconnect() {
    let networks = vec![entry("home", "aa:bb:cc:dd:ee:01", -50, 6, WifiSecurity::Wpa2)];
    let (mut controller, mut net, mut fact) = setup(networks, &[("home", "pw")]);
    let mut now = 0;
    connect_auto_and_settle(&mut controller, &mut net, &mut fact, &mut now);
    assert_eq!(controller.report().unwrap().phase, "associated");

    controller.apply_manual(
        ManualCommand::Disconnect { adapter: ADAPTER.to_string() },
        &mut net,
        &mut fact,
        now + 10,
    );
    assert_eq!(net.disconnect_calls, vec![ADAPTER.to_string()]);
    now += 11;
    let events = controller.tick(&mut net, &mut fact, now);
    assert!(events.iter().any(|e| e.text.contains("suppressed")));
    let report = controller.report().unwrap();
    assert!(report.suppressed);
    assert!(!report.associated);
    assert!(report.desired.is_none());
    let scans = net.trigger_scan_calls.len();
    let connects = net.connect_calls.len();
    for _ in 0..5 {
        now += 2000;
        controller.tick(&mut net, &mut fact, now);
    }
    assert_eq!(net.trigger_scan_calls.len(), scans);
    assert_eq!(net.connect_calls.len(), connects);
    assert_eq!(net.start_ip_config_calls.len(), 1);

    // Explicit re-enable/reconnect rescans and resumes automatic selection.
    controller.apply_manual(
        ManualCommand::Reconnect { adapter: Some(ADAPTER.to_string()) },
        &mut net,
        &mut fact,
        now + 10,
    );
    assert_eq!(net.trigger_scan_calls.len(), scans + 1);
    now += 10 + SCAN_SETTLE_MS;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.connect_calls.len(), connects + 1);
    now += 1;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(controller.report().unwrap().essid.as_deref(), Some("home"));
    assert_eq!(net.start_ip_config_calls.len(), 2);
}

#[test]
fn forgetting_removes_current_and_future_candidacy() {
    let networks = vec![
        entry("home", "aa:bb:cc:dd:ee:01", -40, 6, WifiSecurity::Wpa2),
        entry("cafe", "aa:bb:cc:dd:ee:02", -55, 11, WifiSecurity::Wpa2),
    ];
    let (mut controller, mut net, mut fact) =
        setup(networks, &[("home", "home-pw"), ("cafe", "cafe-pw")]);
    let mut now = 0;
    connect_auto_and_settle(&mut controller, &mut net, &mut fact, &mut now);
    assert_eq!(net.connect_calls[0].essid, "home");

    controller.apply_manual(
        ManualCommand::Forget { essid: "home".to_string() },
        &mut net,
        &mut fact,
        now + 10,
    );
    assert_eq!(fact.forget_calls, vec!["home".to_string()]);
    assert!(!fact.saved_essids().contains(&"home".to_string()));

    // Current association stays until confirmed loss, then home is not a candidate.
    lose_connection(&mut net);
    now += 20;
    controller.tick(&mut net, &mut fact, now);
    now += SCAN_SETTLE_MS;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.connect_calls.len(), 2);
    assert_eq!(net.connect_calls[1].essid, "cafe");
    assert!(net.connect_calls.iter().skip(1).all(|call| call.essid != "home"));
}

#[test]
fn forgetting_sole_credential_stops_reconnect_after_loss() {
    let networks = vec![entry("home", "aa:bb:cc:dd:ee:01", -40, 6, WifiSecurity::Wpa2)];
    let (mut controller, mut net, mut fact) = setup(networks, &[("home", "pw")]);
    let mut now = 0;
    connect_auto_and_settle(&mut controller, &mut net, &mut fact, &mut now);
    controller.apply_manual(
        ManualCommand::Forget { essid: "home".to_string() },
        &mut net,
        &mut fact,
        now + 1,
    );
    lose_connection(&mut net);
    for _ in 0..10 {
        now += 2000;
        controller.tick(&mut net, &mut fact, now);
    }
    assert_eq!(net.connect_calls.len(), 1);
    assert!(controller.report().unwrap().last_error.is_none());
    assert_eq!(controller.report().unwrap().phase, "waiting-for-credentials");
}

#[test]
fn disconnected_scan_backoff_is_exponential_and_not_a_tight_loop() {
    let networks = vec![entry("unknown", "aa:bb:cc:dd:ee:09", -30, 1, WifiSecurity::Wpa2)];
    let (mut controller, mut net, mut fact) = setup(networks, &[("home", "pw")]);
    let mut now = 0;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.trigger_scan_calls.len(), 1);
    let mut trigger_times = vec![0u64];
    // Repeated tick same timestamp must not trigger extra scans.
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.trigger_scan_calls.len(), 1);

    now = SCAN_SETTLE_MS;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.trigger_scan_calls.len(), 2);
    trigger_times.push(now);
    // 1s settle + 1s backoff -> next trigger at 3s.
    now = SCAN_BACKOFF_INITIAL_MS + SCAN_SETTLE_MS + 1;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.trigger_scan_calls.len(), 2);
    now = 3 * SCAN_BACKOFF_INITIAL_MS;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.trigger_scan_calls.len(), 3);
    trigger_times.push(now);
    assert_eq!(trigger_times, vec![0, 1000, 3000]);
    assert!(net.connect_calls.is_empty());
    // Next interval doubles to 4s (trigger at 7s, not before).
    now = 6_999;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.trigger_scan_calls.len(), 3);
    now = 7_000;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.trigger_scan_calls.len(), 4);
    assert!(net.scan_calls.len() >= 7, "scan_calls={}", net.scan_calls.len());
}

#[test]
fn manual_refresh_triggers_scan_but_routine_polls_do_not() {
    let networks = vec![entry("unknown", "aa:bb:cc:dd:ee:09", -30, 1, WifiSecurity::Wpa2)];
    let (mut controller, mut net, mut fact) = setup(networks, &[("home", "pw")]);
    let mut now = 0;
    controller.tick(&mut net, &mut fact, now);
    let initial = net.trigger_scan_calls.len();
    now = 250;
    controller.tick(&mut net, &mut fact, now);
    now = 500;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.trigger_scan_calls.len(), initial);
    let cached_before = net.scan_calls.len();
    assert!(cached_before >= 3);
    controller.apply_manual(
        ManualCommand::Refresh { adapter: Some(ADAPTER.to_string()) },
        &mut net,
        &mut fact,
        now + 1,
    );
    assert_eq!(net.trigger_scan_calls.len(), initial + 1);
    controller.tick(&mut net, &mut fact, now + 2);
    assert!(
        net.scan_calls.len() >= cached_before + 1,
        "before={cached_before} after={}",
        net.scan_calls.len()
    );
}

#[test]
fn connect_retries_are_bounded_with_backoff_and_secret_retrieved_once_per_attempt() {
    let networks = vec![entry("home", "aa:bb:cc:dd:ee:01", -50, 6, WifiSecurity::Wpa2)];
    let (mut controller, mut net, mut fact) = setup(networks, &[("home", "top-secret")]);
    net.fail_connect = Some("association rejected".to_string());
    let mut now = 0;
    controller.tick(&mut net, &mut fact, now);
    now = SCAN_SETTLE_MS;
    let events = controller.tick(&mut net, &mut fact, now);
    assert!(!events.iter().any(|e| e.text.contains("top-secret")));
    assert_eq!(net.connect_calls.len(), 1);
    assert_eq!(fact.retrieve_calls.len(), 1);
    assert!(controller.report().unwrap().last_error.as_deref().unwrap().contains("rejected"));

    // Before the 1s backoff expires there is no retry or tight loop.
    now += 500;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.connect_calls.len(), 1);
    now += 500;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.connect_calls.len(), 2);
    assert_eq!(fact.retrieve_calls.len(), 2);
    // Second retry is 2s later; third exhausts the bound.
    now += 1_500;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.connect_calls.len(), 2);
    now += 500;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.connect_calls.len(), 3);
    assert_eq!(fact.retrieve_calls.len(), 3);
    assert_eq!(net.connect_calls.len(), MAX_CONNECT_ATTEMPTS as usize);
    assert!(controller.report().unwrap().last_error.as_deref().unwrap().contains("3 attempts"));

    // No immediate fourth connect; scan backoff resumes.
    now += 100;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.connect_calls.len(), 3);
    assert!(fact.retrieve_calls.len() <= 3);
    // No event ever contains the plaintext secret.
    let report = controller.report().unwrap();
    assert!(!format!("{report:?}").contains("top-secret"));
}

#[test]
fn exactly_one_dhcp_generation_per_new_association_linkgen_change_and_reconnect() {
    let networks = vec![entry("home", "aa:bb:cc:dd:ee:01", -50, 6, WifiSecurity::Wpa2)];
    let (mut controller, mut net, mut fact) = setup(networks, &[("home", "pw")]);
    let mut now = 0;
    connect_auto_and_settle(&mut controller, &mut net, &mut fact, &mut now);
    assert_eq!(net.start_ip_config_calls, vec![(ADAPTER.to_string(), 1)]);
    for _ in 0..4 {
        now += 1000;
        controller.tick(&mut net, &mut fact, now);
    }
    assert_eq!(net.start_ip_config_calls.len(), 1);

    // Link generation advances while still associated: one new generation.
    net.adapters[0].link_generation = Some(2);
    controller.tick(&mut net, &mut fact, now + 1);
    assert_eq!(
        net.start_ip_config_calls,
        vec![(ADAPTER.to_string(), 1), (ADAPTER.to_string(), 2)]
    );
    controller.tick(&mut net, &mut fact, now + 2);
    assert_eq!(net.start_ip_config_calls.len(), 2);

    // Confirmed loss followed by reassociation to the same SSID: one generation.
    lose_connection(&mut net);
    now += 100;
    controller.tick(&mut net, &mut fact, now);
    now += SCAN_SETTLE_MS;
    controller.tick(&mut net, &mut fact, now);
    now += 1;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(
        net.start_ip_config_calls,
        vec![
            (ADAPTER.to_string(), 1),
            (ADAPTER.to_string(), 2),
            (ADAPTER.to_string(), 3)
        ]
    );
    assert_eq!(net.connect_calls.len(), 2);
}

#[test]
fn dhcp_bound_and_dhcp_failures_are_distinct_from_association() {
    let networks = vec![entry("home", "aa:bb:cc:dd:ee:01", -50, 6, WifiSecurity::Wpa2)];
    let (mut controller, mut net, mut fact) = setup(networks, &[("home", "pw")]);
    let mut now = 0;
    connect_auto_and_settle(&mut controller, &mut net, &mut fact, &mut now);
    let report = controller.report().unwrap();
    assert!(report.associated);
    assert!(!report.dhcp_bound);
    assert_eq!(report.phase, "associated");

    let mut bound = DhcpStatus::default();
    bound.iface = Some(ADAPTER.to_string());
    bound.state = "bound".to_string();
    bound.ip = Some("10.0.0.24".to_string());
    net.dhcp_statuses.insert(ADAPTER.to_string(), bound);
    controller.tick(&mut net, &mut fact, now + 1);
    let report = controller.report().unwrap();
    assert_eq!(report.phase, "dhcp-bound");
    assert!(report.dhcp_bound);
    assert_eq!(report.dhcp_ip.as_deref(), Some("10.0.0.24"));
    assert!(report.dhcp_error.is_none());

    // Backend status read error is surfaced, not hidden.
    net.dhcp_statuses.clear();
    net.fail_dhcp_status.insert(ADAPTER.to_string(), "status file unreadable".to_string());
    controller.tick(&mut net, &mut fact, now + 2);
    let report = controller.report().unwrap();
    assert!(!report.dhcp_bound);
    assert!(report.dhcp_error.as_deref().unwrap().contains("status file unreadable"));
    assert!(report.phase != "dhcp-bound");

    // A spawn failure for a fresh association is reported and still one generation.
    net.fail_dhcp_status.clear();
    net.fail_start_ip_config = Some("spawn denied".to_string());
    lose_connection(&mut net);
    now += 3;
    controller.tick(&mut net, &mut fact, now);
    now += SCAN_SETTLE_MS;
    controller.tick(&mut net, &mut fact, now);
    now += 1;
    let events = controller.tick(&mut net, &mut fact, now);
    assert!(events.iter().any(|e| e.is_error && e.text.contains("spawn denied")));
    let report = controller.report().unwrap();
    assert!(report.associated);
    assert!(!report.dhcp_bound);
    assert!(report.last_error.as_deref().unwrap().contains("spawn denied"));
    assert_eq!(net.start_ip_config_calls.last(), Some(&(ADAPTER.to_string(), 2)));
}

#[test]
fn manual_association_loss_resumes_automatic_selection() {
    let networks = vec![
        entry("home", "aa:bb:cc:dd:ee:01", -40, 6, WifiSecurity::Wpa2),
        entry("cafe", "aa:bb:cc:dd:ee:02", -75, 11, WifiSecurity::Wpa2),
    ];
    let (mut controller, mut net, mut fact) =
        setup(networks, &[("home", "pw"), ("cafe", "pw2")]);
    let mut now = 0;
    controller.apply_manual(
        ManualCommand::Connect {
            adapter: ADAPTER.to_string(),
            essid: "cafe".to_string(),
            security: WifiSecurity::Wpa2,
        },
        &mut net,
        &mut fact,
        now,
    );
    assert_eq!(net.connect_calls[0].essid, "cafe");
    now += 1;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(controller.report().unwrap().essid.as_deref(), Some("cafe"));
    assert_eq!(controller.report().unwrap().desired.as_deref(), Some("cafe"));

    lose_connection(&mut net);
    now += 10;
    controller.tick(&mut net, &mut fact, now);
    now += SCAN_SETTLE_MS;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.connect_calls.len(), 2);
    assert_eq!(net.connect_calls[1].essid, "home");
    now += 1;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.start_ip_config_calls.len(), 2);
}

#[test]
fn credential_backend_errors_wait_without_scanning_or_connecting() {
    let networks = vec![entry("home", "aa:bb:cc:dd:ee:01", -40, 6, WifiSecurity::Wpa2)];
    let (mut controller, mut net, mut fact) = setup(networks, &[("home", "pw")]);
    fact.fail_list = Some("factotum locked".to_string());
    let mut now = 0;
    controller.tick(&mut net, &mut fact, now);
    now += 5000;
    controller.tick(&mut net, &mut fact, now);
    assert!(net.trigger_scan_calls.is_empty());
    assert!(net.connect_calls.is_empty());
    let report = controller.report().unwrap();
    assert_eq!(report.phase, "waiting-for-credentials");
    assert!(report.last_error.as_deref().unwrap().contains("factotum locked"));

    fact.fail_list = None;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.trigger_scan_calls.len(), 1);
    now += SCAN_SETTLE_MS;
    controller.tick(&mut net, &mut fact, now);
    assert_eq!(net.connect_calls.len(), 1);
}

#[test]
fn controller_policy_command_api_emits_deterministic_actions() {
    let mut policy = StickyWifiPolicy::new();
    let actions = policy.command(
        ManualCommand::Connect {
            adapter: ADAPTER.to_string(),
            essid: "home".to_string(),
            security: WifiSecurity::Wpa2,
        },
        100,
    );
    assert_eq!(
        actions,
        vec![Action::Connect {
            adapter: ADAPTER.to_string(),
            essid: "home".to_string(),
            security: WifiSecurity::Wpa2,
        }]
    );
    let actions = policy.command(
        ManualCommand::Disconnect { adapter: ADAPTER.to_string() },
        101,
    );
    assert_eq!(actions, vec![Action::Disconnect { adapter: ADAPTER.to_string() }]);
    let actions = policy.command(ManualCommand::Forget { essid: "home".to_string() }, 102);
    assert_eq!(actions, vec![Action::Forget { essid: "home".to_string() }]);
    let timeout = CONNECT_TIMEOUT_MS;
    assert!(timeout >= SCAN_SETTLE_MS);
}
