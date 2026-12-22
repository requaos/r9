//! Control/status file channel tests for the serialized `netmgr --auto` daemon.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use netmgr::backend::{MockFactotumBackend, MockNetBackend};
use netmgr::control::{
    AutoStatus, ControlCommand, ControlRequest, format_auto_status, format_control_request,
    parse_auto_status, parse_control_request, read_auto_status, read_control_request,
    status_is_active, write_auto_status, write_control_request,
};
use netmgr::{
    Adapter, Controller, ManualCommand, Media, PolicyStatus, WifiSecurity, WifiState,
};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    root: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("netmgr-ctl-{tag}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn control_request_roundtrips_every_command_without_secrets() {
    let commands = vec![
        ControlCommand::Connect {
            adapter: "ether1".to_string(),
            essid: "Cafe\u{00e9} 100% 'Net'".to_string(),
            security: WifiSecurity::Wpa2,
        },
        ControlCommand::Connect {
            adapter: "ether1".to_string(),
            essid: "open net".to_string(),
            security: WifiSecurity::Open,
        },
        ControlCommand::Disconnect { adapter: "ether1".to_string() },
        ControlCommand::Forget { essid: "Cafe\nNet".to_string() },
        ControlCommand::Reconnect { adapter: Some("ether1".to_string()) },
        ControlCommand::Reconnect { adapter: None },
        ControlCommand::Refresh { adapter: Some("ether1".to_string()) },
        ControlCommand::Refresh { adapter: None },
    ];
    for (index, command) in commands.into_iter().enumerate() {
        let request = ControlRequest { seq: 100 + index as u64, command };
        let text = format_control_request(&request);
        assert!(!text.contains("psk"), "{text}");
        let parsed = parse_control_request(&text).unwrap();
        assert_eq!(parsed, request, "wire text:\n{text}");
    }
}

#[test]
fn control_request_accepts_enable_alias_and_rejects_malformed_requests() {
    let parsed = parse_control_request("seq=7\nop=enable\nadapter=ether1\n").unwrap();
    assert_eq!(
        parsed,
        ControlRequest {
            seq: 7,
            command: ControlCommand::Reconnect { adapter: Some("ether1".to_string()) }
        }
    );
    let parsed = parse_control_request("# comment\nseq=8\nop=refresh\n").unwrap();
    assert_eq!(parsed, ControlRequest { seq: 8, command: ControlCommand::Refresh { adapter: None } });

    for bad in [
        "",
        "op=disconnect\nadapter=ether1\n",
        "seq=x\nop=disconnect\nadapter=ether1\n",
        "seq=1\nop=bogus\n",
        "seq=1\nop=connect\nadapter=ether1\nessid=home\nsecurity=wep\n",
        "seq=1\nop=connect\nadapter=ether1\nessid=home\n",
        "seq=1\nop=disconnect\n",
        "seq=1\nop=forget\nessid=\n",
        "not a key line\n",
        "seq=1\nop=refresh\nadapter=bad%41\n",
    ] {
        assert!(parse_control_request(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn control_commands_map_to_manual_commands() {
    assert_eq!(
        ControlCommand::Connect {
            adapter: "ether1".to_string(),
            essid: "home".to_string(),
            security: WifiSecurity::Wpa3
        }
        .to_manual(),
        ManualCommand::Connect {
            adapter: "ether1".to_string(),
            essid: "home".to_string(),
            security: WifiSecurity::Wpa3
        }
    );
    assert_eq!(
        ControlCommand::Reconnect { adapter: None }.to_manual(),
        ManualCommand::Reconnect { adapter: None }
    );
}

#[test]
fn auto_status_roundtrips_fields_and_distinguishes_association_from_dhcp_bound() {
    let mut report = PolicyStatus::default();
    report.adapter = Some("ether1".to_string());
    report.phase = "associated".to_string();
    report.desired = Some("Cafe Net".to_string());
    report.desired_manual = true;
    report.associated = true;
    report.essid = Some("Cafe Net".to_string());
    report.bssid = Some("aa:bb:cc:dd:ee:01".to_string());
    report.ip_generation = Some(4);
    report.dhcp_state = Some("error".to_string());
    report.dhcp_bound = false;
    report.dhcp_ip = None;
    report.dhcp_error = Some("spawn failed\nnext line".to_string());
    report.last_error = Some("100% failed".to_string());

    let mut status = AutoStatus::from_report(Some(&report));
    status.state = "running".to_string();
    status.pid = 42;
    status.heartbeat_ms = 1_000;
    status.ack = 9;
    status.result = "error: 100% failed\nnext line".to_string();
    let text = format_auto_status(&status);
    let parsed = parse_auto_status(&text);
    assert_eq!(parsed, status);
    assert!(parsed.associated);
    assert!(!parsed.dhcp_bound);
    assert_eq!(parsed.dhcp_state, "error");
    assert_eq!(parsed.dhcp_ip, "");
    assert_eq!(parsed.dhcp_error, "spawn failed\nnext line");
    assert_eq!(parsed.result, "error: 100% failed\nnext line");
    assert!(!text.contains('\u{0}'));

    report.phase = "dhcp-bound".to_string();
    report.dhcp_state = Some("bound".to_string());
    report.dhcp_bound = true;
    report.dhcp_ip = Some("10.0.0.24".to_string());
    report.dhcp_error = None;
    let bound = AutoStatus::from_report(Some(&report));
    assert!(bound.dhcp_bound);
    assert_eq!(bound.dhcp_ip, "10.0.0.24");
    assert_eq!(bound.dhcp_generation, 4);
    assert_ne_assoc_bound(&bound);

    let none = AutoStatus::from_report(None);
    assert_eq!(none.phase, "no-wireless");
    assert!(!none.associated);
}

fn assert_ne_assoc_bound(status: &AutoStatus) {
    assert_eq!(status.phase, "dhcp-bound");
    let parsed = parse_auto_status(&format_auto_status(status));
    assert!(parsed.associated);
    assert!(parsed.dhcp_bound);
}

#[test]
fn auto_status_is_active_only_for_fresh_running_heartbeats() {
    let mut status = AutoStatus {
        state: "running".to_string(),
        heartbeat_ms: 10_000,
        ..AutoStatus::default()
    };
    assert!(status_is_active(&status, 10_000, 15_000));
    assert!(status_is_active(&status, 25_000, 15_000));
    assert!(!status_is_active(&status, 25_001, 15_000));
    status.state = "stopped".to_string();
    assert!(!status_is_active(&status, 10_000, 15_000));
    let mut zero = AutoStatus::default();
    zero.state = "running".to_string();
    assert!(!status_is_active(&zero, 10_000, 15_000));
}

#[test]
fn status_parser_tolerates_malformed_and_unknown_lines() {
    let status = parse_auto_status(
        "state=running\npid=bad\nheartbeat_ms=123\nack=7\nunknown=value\nmissing equals\n\nessid=home%20net\ndhcp_bound=yes\n",
    );
    assert_eq!(status.state, "running");
    assert_eq!(status.pid, 0);
    assert_eq!(status.heartbeat_ms, 123);
    assert_eq!(status.ack, 7);
    assert_eq!(status.essid, "home net");
    assert!(status.dhcp_bound);
}

#[test]
fn control_and_status_files_use_atomic_replace_with_sequence_ack() {
    let dir = TempDir::new("files");
    let ctl = dir.path("netmgr.auto.ctl");
    let status_path = dir.path("netmgr.auto.status");

    assert_eq!(read_control_request(&ctl).unwrap(), None);
    assert!(read_auto_status(&status_path).is_none());

    let request = ControlRequest {
        seq: 11,
        command: ControlCommand::Connect {
            adapter: "ether1".to_string(),
            essid: "Cafe Net".to_string(),
            security: WifiSecurity::Wpa2,
        },
    };
    write_control_request(&ctl, &request).unwrap();
    assert_eq!(read_control_request(&ctl).unwrap(), Some(request));
    // On-disk control file never contains credentials or plaintext PSKs.
    let ctl_text = fs::read_to_string(&ctl).unwrap();
    assert!(ctl_text.contains("seq=11"));
    assert!(!ctl_text.contains("psk"));

    let mut status = AutoStatus {
        state: "running".to_string(),
        pid: 7,
        heartbeat_ms: 500,
        ack: 11,
        result: "ok".to_string(),
        phase: "associated".to_string(),
        adapter: "ether1".to_string(),
        associated: true,
        essid: "Cafe Net".to_string(),
        ..AutoStatus::default()
    };
    write_auto_status(&status_path, &status).unwrap();
    assert_eq!(read_auto_status(&status_path), Some(status.clone()));
    status.ack = 12;
    status.result = "error: connect failed".to_string();
    write_auto_status(&status_path, &status).unwrap();
    let read = read_auto_status(&status_path).unwrap();
    assert_eq!(read.ack, 12);
    assert_eq!(read.result, "error: connect failed");
    // No leftover temp file after atomic rename.
    assert!(!dir.path("netmgr.auto.status.tmp").exists());
    assert!(!dir.path("netmgr.auto.ctl.tmp").exists());

    fs::write(&ctl, "not a request\n").unwrap();
    assert!(read_control_request(&ctl).is_err());
}

#[test]
fn serialized_control_roundtrip_acks_manual_commands_and_applies_mutations() {
    let dir = TempDir::new("roundtrip");
    let ctl = dir.path("netmgr.auto.ctl");
    let status_path = dir.path("netmgr.auto.status");
    let mut adapter = Adapter::new("ether1", Media::Wireless);
    adapter.link_up = false;
    adapter.wifi_state = Some(WifiState::Disconnected);
    let mut net = MockNetBackend::with_adapters(vec![adapter]);
    let mut fact = MockFactotumBackend::new();
    fact.save_credential("Cafe Net", "hunter2");
    let mut controller = Controller::new();

    // A GUI-like client publishes a sequenced manual connect without a secret.
    let request = ControlRequest {
        seq: 5,
        command: ControlCommand::Connect {
            adapter: "ether1".to_string(),
            essid: "Cafe Net".to_string(),
            security: WifiSecurity::Wpa2,
        },
    };
    write_control_request(&ctl, &request).unwrap();
    let ctl_text = fs::read_to_string(&ctl).unwrap();
    assert!(!ctl_text.contains("hunter2"));

    // The daemon-side loop reads the request, applies it serially, and acks.
    let parsed = read_control_request(&ctl).unwrap().unwrap();
    let events = controller.apply_manual(
        parsed.command.to_manual(),
        &mut net,
        &mut fact,
        parsed.seq,
    );
    assert!(events.iter().all(|event| !event.text.contains("hunter2")));
    assert_eq!(fact.retrieve_calls, vec!["Cafe Net".to_string()]);
    assert_eq!(net.connect_calls.len(), 1);
    assert_eq!(net.connect_calls[0].essid, "Cafe Net");
    controller.tick(&mut net, &mut fact, 5);
    assert_eq!(net.start_ip_config_calls.len(), 1);
    let mut status = AutoStatus::from_report(controller.report().as_ref());
    status.state = "running".to_string();
    status.pid = 99;
    status.heartbeat_ms = 1_000;
    status.ack = parsed.seq;
    status.result = "ok".to_string();
    write_auto_status(&status_path, &status).unwrap();

    let ack = read_auto_status(&status_path).unwrap();
    assert_eq!(ack.ack, 5);
    assert_eq!(ack.result, "ok");
    assert!(status_is_active(&ack, 1_100, 15_000));
    assert!(ack.associated);
    assert!(!ack.dhcp_bound);
    assert_eq!(ack.phase, "associated");
    assert_eq!(ack.dhcp_generation, 1);

    // A second sequenced command (forget) gets a newer ack and removes the key.
    let forget = ControlRequest {
        seq: 6,
        command: ControlCommand::Forget { essid: "Cafe Net".to_string() },
    };
    write_control_request(&ctl, &forget).unwrap();
    let parsed = read_control_request(&ctl).unwrap().unwrap();
    assert_eq!(parsed.seq, 6);
    controller.apply_manual(parsed.command.to_manual(), &mut net, &mut fact, 1_005);
    assert_eq!(fact.forget_calls, vec!["Cafe Net".to_string()]);
    assert!(!fact.saved_essids().contains(&"Cafe Net".to_string()));
}

#[test]
fn formatted_requests_and_status_are_line_oriented_and_escaped() {
    let request = ControlRequest {
        seq: 1,
        command: ControlCommand::Connect {
            adapter: "ether1".to_string(),
            essid: "line\nbreak 100%".to_string(),
            security: WifiSecurity::Wpa3,
        },
    };
    let text = format_control_request(&request);
    assert_eq!(text.lines().filter(|line| !line.is_empty()).count(), 5);
    assert!(text.contains("essid=line%0Abreak%20100%25"));
    assert_eq!(parse_control_request(&text).unwrap(), request);

    let status = AutoStatus {
        state: "running".to_string(),
        phase: "associated".to_string(),
        last_error: "line1\nline2".to_string(),
        ..AutoStatus::default()
    };
    let wire = format_auto_status(&status);
    assert_eq!(parse_auto_status(&wire), status);
    assert!(wire.lines().all(|line| line.contains('=')));
}
