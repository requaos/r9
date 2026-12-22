//! Host pins for `/net/ipifc` command generation, the DHCPv4 wire and
//! DORA exchange, the packet dissector and Wake-on-LAN.

use nettools::addr::{Ip, Mac};
use nettools::ip::config::{IfaceConfig, apply, cmd_ipconfig};
use nettools::ip::dhcp::{
    BOOTREPLY, DHCPACK, DHCPDISCOVER, DHCPOFFER, DhcpMessage, DhcpTransport, OPT_DNS, OPT_LEASE_TIME,
    OPT_MESSAGE_TYPE, OPT_REQUESTED_IP, OPT_ROUTER, OPT_SERVER_ID, OPT_SUBNET_MASK, dora,
};
use nettools::ip::lifecycle::{self, LinkObservation};
use nettools::ip::misc::{magic_packet, parse_magic};
use nettools::ip::snoopy::{Layer, dissect, ninep_header};
use nettools::netio::{MockNet, NetFs};

fn mac() -> Mac {
    Mac([0x00, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e])
}

#[test]
fn ipconfig_generates_the_ipifc_verbs() {
    let cfg = IfaceConfig {
        media: "ether".into(),
        dev: "/net/ether0".into(),
        laddr: Some("10.0.0.2".parse().unwrap()),
        mask: Some("255.255.255.0".parse().unwrap()),
        mtu: Some(1514),
        gateway: Some("10.0.0.1".parse().unwrap()),
        hostname: Some("host".into()),
        domain: Some("lab".into()),
        dns: vec!["10.0.0.53".parse().unwrap()],
        ipv6: true,
        routing: false,
        raddr: None,
    };
    assert_eq!(cfg.verbs()[0], "bind ether /net/ether0");
    assert_eq!(cfg.verbs()[1], "add 10.0.0.2 255.255.255.0");
    assert_eq!(cfg.route_verbs(), vec!["add 0.0.0.0 0.0.0.0 10.0.0.1"]);
    assert!(cfg.ndb_record().contains("dns=10.0.0.53"));

    let mut net = MockNet::new();
    net.proto("ipifc");
    assert_eq!(apply(&mut net, &cfg).unwrap(), "ipifc/1");
    assert_eq!(net.read_str("ipifc/1/ctl").unwrap(), "ra6 recvra 1");
}

struct Script {
    replies: Vec<Vec<u8>>,
}

impl DhcpTransport for Script {
    fn send(&mut self, packet: &[u8]) -> Result<(), String> {
        let request = DhcpMessage::decode(packet)?;
        match request.msg_type() {
            Some(DHCPDISCOVER) => {
                let mut offer = DhcpMessage {
                    op: BOOTREPLY,
                    xid: request.xid,
                    yiaddr: "10.0.0.50".parse().unwrap(),
                    siaddr: "10.0.0.1".parse().unwrap(),
                    ..DhcpMessage::default()
                };
                offer.push_u8(OPT_MESSAGE_TYPE, DHCPOFFER);
                offer.push_ip(OPT_SERVER_ID, "10.0.0.1".parse().unwrap());
                self.replies.push(offer.encode());
            }
            Some(nettools::ip::dhcp::DHCPREQUEST) => {
                let mut ack = DhcpMessage {
                    op: BOOTREPLY,
                    xid: request.xid,
                    yiaddr: "10.0.0.50".parse().unwrap(),
                    ..DhcpMessage::default()
                };
                ack.push_u8(OPT_MESSAGE_TYPE, DHCPACK);
                ack.push_ip(OPT_SERVER_ID, "10.0.0.1".parse().unwrap());
                ack.push_u32(OPT_LEASE_TIME, 900);
                ack.push_ip(OPT_SUBNET_MASK, "255.255.255.0".parse().unwrap());
                ack.push(OPT_ROUTER, &[10, 0, 0, 1]);
                ack.push(OPT_DNS, &[10, 0, 0, 53]);
                self.replies.push(ack.encode());
            }
            _ => {}
        }
        Ok(())
    }

    fn recv(&mut self, _timeout_ms: u64) -> Result<Vec<u8>, String> {
        if self.replies.is_empty() {
            return Err("script exhausted".into());
        }
        Ok(self.replies.remove(0))
    }
}

#[test]
fn dhcp_dora_wire_round_trip() {
    let mut transport = Script { replies: Vec::new() };
    let (ack, lease) = dora(&mut transport, mac(), "host", 0x1234).unwrap();
    assert_eq!(ack.msg_type(), Some(DHCPACK));
    assert_eq!(lease.ip.to_string(), "10.0.0.50");
    assert_eq!(lease.mask.unwrap().to_string(), "255.255.255.0");
    assert_eq!(lease.lease_secs, 900);
    assert_eq!(lease.dns[0].to_string(), "10.0.0.53");

    let mut request = DhcpMessage::client(DHCPDISCOVER, 9, mac(), "host");
    request.push_ip(OPT_REQUESTED_IP, "10.0.0.50".parse().unwrap());
    let back = DhcpMessage::decode(&request.encode()).unwrap();
    assert_eq!(back.requested_ip(), Some("10.0.0.50".parse::<Ip>().unwrap()));
}

fn ethernet(etype: u16, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![0u8; 14];
    frame[..6].copy_from_slice(&[2, 0, 0, 0, 0, 2]);
    frame[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
    frame[12..14].copy_from_slice(&etype.to_be_bytes());
    frame.extend_from_slice(payload);
    frame
}

#[test]
fn snoopy_decodes_ethernet_ipv4_tcp_9p_and_ipv6() {
    let mut ninep = Vec::new();
    ninep.extend_from_slice(&21u32.to_le_bytes());
    ninep.push(100);
    ninep.extend_from_slice(&7u16.to_le_bytes());
    ninep.extend_from_slice(&8192u32.to_le_bytes());
    ninep.extend_from_slice(&16u16.to_le_bytes());
    assert_eq!(ninep_header(&ninep), Some((100, 7, 21)));

    let mut tcp = vec![0u8; 20];
    tcp[0..2].copy_from_slice(&1234u16.to_be_bytes());
    tcp[2..4].copy_from_slice(&564u16.to_be_bytes());
    tcp[12] = 0x50;
    tcp[13] = 0x18;
    tcp.extend_from_slice(&ninep);
    let mut ip = vec![0u8; 20];
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&((20 + tcp.len()) as u16).to_be_bytes());
    ip[8] = 64;
    ip[9] = 6;
    ip[12..16].copy_from_slice(&[10, 0, 0, 1]);
    ip[16..20].copy_from_slice(&[10, 0, 0, 2]);
    ip.extend_from_slice(&tcp);
    let d = dissect(&ethernet(0x0800, &ip));
    assert!(matches!(d.layers[1], Layer::Ipv4 { proto: 6, ttl: 64, .. }));
    assert!(matches!(d.layers[2], Layer::Tcp { src: 1234, dst: 564, .. }));
    assert!(d.layers.iter().any(|l| matches!(l, Layer::NineP { kind: 100, .. })));

    let mut ip6 = vec![0u8; 40];
    ip6[0] = 0x60;
    ip6[4..6].copy_from_slice(&8u16.to_be_bytes());
    ip6[6] = 58;
    ip6[7] = 255;
    ip6[8..24].copy_from_slice(&"2001:db8::1".parse::<Ip>().unwrap().to_v6());
    ip6[24..40].copy_from_slice(&"2001:db8::2".parse::<Ip>().unwrap().to_v6());
    ip6.extend_from_slice(&[128, 0, 0, 0, 0, 1, 0, 2]);
    let d = dissect(&ethernet(0x86dd, &ip6));
    assert!(matches!(d.layers[1], Layer::Ipv6 { next: 58, hop: 255, .. }));
    assert!(matches!(d.layers[2], Layer::Icmp6 { typ: 128, .. }));
}

#[test]
fn wake_on_lan_magic_packet_round_trips() {
    let packet = magic_packet(mac(), None);
    assert_eq!(packet.len(), 102);
    assert_eq!(parse_magic(&packet), Some((mac(), None)));
    assert!(parse_magic(&packet[1..]).is_none());
}

fn ipconfig_output(args: &[&str]) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cmd_ipconfig(&args, &mut out, &mut err);
    (code, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&err).into_owned())
}

#[test]
fn ipconfig_ipv6_ra_only_never_runs_dhcp_or_preconfig() {
    let (code, out, err) = ipconfig_output(&["-6", "-n", "ether", "/net/ether1"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "bind ether /net/ether1\nra6 recvra 1\n");
    assert!(!out.contains("::"), "no DHCP preconfig marker: {out}");
    assert!(!out.contains("add"), "no IPv4 address add: {out}");
    assert!(!out.contains("ip="), "no ndb IPv4 record: {out}");

    let (code, out, err) = ipconfig_output(&["-6", "-n", "ether", "/net/ether1", "add", "10.0.0.2", "24"]);
    assert_eq!(code, 0, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "bind ether /net/ether1");
    assert_eq!(lines[1], "add 10.0.0.2 255.255.255.0");
    assert_eq!(lines[2], "ra6 recvra 1");
    assert_eq!(out.matches("bind ").count(), 1, "one bind per invocation: {out}");

    let (code, out, err) = ipconfig_output(&["-6", "-n", "ether", "/net/ether0"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "bind ether /net/ether0\nra6 recvra 1\n");
}

#[test]
fn ipconfig_lifecycle_parse_dry_run_and_help() {
    let (code, out, err) = ipconfig_output(&["-L", "-n", "ether", "/net/ether1"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "bind ether /net/ether1\n");
    assert!(!out.contains("::"), "lifecycle dry-run does not DORA: {out}");

    let (code, out, err) = ipconfig_output(&["-L", "-6", "-n", "ether", "/net/ether1"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "bind ether /net/ether1\nra6 recvra 1\n");

    let (code, _out, err) = ipconfig_output(&["-L", "ether"]);
    assert_eq!(code, 2);
    assert!(err.contains("-L"), "{err}");

    let (code, _out, err) = ipconfig_output(&["-L", "-n", "loopback", "/dev/null"]);
    assert_eq!(code, 2);
    assert!(err.contains("-L"), "{err}");

    let (code, out, err) = ipconfig_output(&["--help"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("-L"), "{out}");
    assert!(out.contains("-6"), "{out}");
    assert!(out.contains("DHCPv6"), "{out}");
    assert!(out.contains("/tmp/ipconfig-<ifname>.status"), "{out}");
}

#[test]
fn two_interface_static_configs_bind_per_interface() {
    let cfg0 = IfaceConfig {
        media: "ether".into(),
        dev: "/net/ether0".into(),
        laddr: Some("10.0.0.2".parse().unwrap()),
        mask: Some("255.255.255.0".parse().unwrap()),
        ipv6: true,
        ..IfaceConfig::default()
    };
    let cfg1 = IfaceConfig {
        media: "ether".into(),
        dev: "/net/ether1".into(),
        laddr: Some("10.0.1.2".parse().unwrap()),
        mask: Some("255.255.255.0".parse().unwrap()),
        ..IfaceConfig::default()
    };
    let mut net = MockNet::new();
    net.proto("ipifc");
    let conv0 = apply(&mut net, &cfg0).unwrap();
    let conv1 = apply(&mut net, &cfg1).unwrap();
    assert_eq!(conv0, "ipifc/1");
    assert_eq!(conv1, "ipifc/2");
    let log: Vec<String> =
        net.log.iter().map(|(p, d)| format!("{p}: {}", String::from_utf8_lossy(d))).collect();
    assert_eq!(log.iter().filter(|l| l.contains("bind ether /net/ether0")).count(), 1);
    assert_eq!(log.iter().filter(|l| l.contains("bind ether /net/ether1")).count(), 1);
    assert!(log.iter().position(|l| l.contains("bind ether /net/ether0")).unwrap()
        < log.iter().position(|l| l.contains("add 10.0.0.2 255.255.255.0")).unwrap());
    assert!(log.iter().position(|l| l.contains("add 10.0.0.2 255.255.255.0")).unwrap()
        < log.iter().position(|l| l.contains("ra6 recvra 1")).unwrap());
    assert!(log.iter().position(|l| l.contains("bind ether /net/ether1")).unwrap()
        < log.iter().position(|l| l.contains("add 10.0.1.2 255.255.255.0")).unwrap());
}

#[test]
fn link_observation_fixture_respects_association_and_generation() {
    let ifstats_up = "link: 1\nlinkgen: 4\nvq0: avail=0 used=0\n";
    let wired = lifecycle::observation_from_text(ifstats_up, false, None, 0).unwrap();
    assert_eq!(
        wired,
        LinkObservation { link_up: true, associated: true, link_gen: 4, assoc_gen: 0 }
    );
    assert!(wired.ready());

    let wifi_connected = "state=connected\nessid=lab\nbssid=00:11:22:33:44:55\nrssi=-50\nchannel=6\nsecurity=wpa2\nlink=up\n";
    let obs = lifecycle::observation_from_text("link: 1\nlinkgen: 9\n", true, Some(wifi_connected), 3).unwrap();
    assert!(obs.ready());
    assert_eq!(obs.generation(), lifecycle::Generation::new(9, 3));

    let wifi_link_down = wifi_connected.replace("link=up", "link=down");
    let obs = lifecycle::observation_from_text("link: 1\nlinkgen: 9\n", true, Some(&wifi_link_down), 3).unwrap();
    assert!(!obs.ready(), "association requires wifistatus link=up");

    let wifi_disconnected = wifi_connected
        .replace("state=connected", "state=disconnected")
        .replace("link=up", "link=down");
    let obs = lifecycle::observation_from_text("link: 1\nlinkgen: 9\n", true, Some(&wifi_disconnected), 0).unwrap();
    assert!(!obs.ready(), "wifi must be state=connected before DHCP");

    let obs = lifecycle::observation_from_text("link: 0\nlinkgen: 10\n", false, None, 0).unwrap();
    assert!(!obs.ready());
    assert!(lifecycle::observation_from_text("garbage", false, None, 0).is_err());
    assert!(lifecycle::observation_from_text("link: 1\nlinkgen: 1\n", true, None, 0).is_err());
}
