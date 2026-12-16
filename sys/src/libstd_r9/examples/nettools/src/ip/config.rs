//! `ipconfig` — the `/net/ipifc` control verbs a configuration produces,
//! kept as data so the host tests read them without a network stack.

use std::io::Write;

use crate::addr::{class_mask, dial_text, Ip, Mac, Prefix};
use crate::cli::{number, Args};
use crate::netio::{clone_conv, NetFs, RealNet};

/// The interface configuration a command line (or DHCP) describes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IfaceConfig {
    pub media: String,
    pub dev: String,
    pub laddr: Option<Ip>,
    pub mask: Option<Ip>,
    pub raddr: Option<Ip>,
    pub mtu: Option<u16>,
    pub gateway: Option<Ip>,
    pub hostname: Option<String>,
    pub domain: Option<String>,
    pub dns: Vec<Ip>,
    pub ipv6: bool,
    pub routing: bool,
}

impl IfaceConfig {
    /// The verbs written to `ipifc/N/ctl`, in the donor's order: bind,
    /// address, mtu, forwarding, router-advertisement reception.
    pub fn verbs(&self) -> Vec<String> {
        let mut out = Vec::new();
        let media = self.media.as_str();
        if media == "loopback" {
            out.push("bind loopback".into());
        } else if !self.dev.is_empty() {
            out.push(format!("bind {media} {}", self.dev));
        }
        if let Some(addr) = self.laddr {
            let mask = self.mask.unwrap_or_else(|| class_mask(addr).mask());
            let mut add = format!("add {addr} {mask}");
            if let Some(r) = self.raddr {
                add.push_str(&format!(" {r}"));
            }
            out.push(add);
        }
        if let Some(mtu) = self.mtu {
            out.push(format!("mtu {mtu}"));
        }
        if self.routing {
            out.push("iprouting 1".into());
        }
        if self.ipv6 {
            out.push("ra6 recvra 1".into());
        }
        out
    }

    /// The verbs written to `iproute`: a default route from the gateway.
    pub fn route_verbs(&self) -> Vec<String> {
        match self.gateway {
            Some(gw) if gw.is_v4() => vec![format!("add 0.0.0.0 0.0.0.0 {gw}")],
            Some(gw) => vec![format!("add :: :: {gw}")],
            None => Vec::new(),
        }
    }

    /// The `ndb` record `ipconfig` leaves for the resolver.
    pub fn ndb_record(&self) -> String {
        let Some(addr) = self.laddr else { return String::new() };
        let host = self.hostname.clone().unwrap_or_else(|| "r9".into());
        let mut line = format!("ip={addr} sys={host}");
        if let Some(d) = &self.domain {
            line.push_str(&format!(" dom={host}.{d}"));
        }
        for d in &self.dns {
            line.push_str(&format!(" dns={d}"));
        }
        line.push('\n');
        line
    }

    /// The `/net/cs` request another program would use to reach a host.
    pub fn dial(&self, host: &str, service: &str) -> String {
        format!("tcp!{}", dial_text(host, service))
    }
}

/// A lease from DHCP folded into an interface configuration.
pub fn config_from_lease(mut cfg: IfaceConfig, lease: &super::dhcp::Lease, hostname: &str) -> IfaceConfig {
    cfg.laddr = Some(lease.ip);
    cfg.mask = lease.mask;
    cfg.gateway = lease.routers.first().copied();
    cfg.dns = lease.dns.clone();
    cfg.domain = lease.domain.clone();
    cfg.hostname = Some(hostname.into());
    cfg
}

/// Write the interface's `bind` verb alone — the donor's `binddevice`,
/// which `dhcpquery` needs before it opens its broadcast socket.
pub fn bind_media(net: &mut dyn NetFs, cfg: &IfaceConfig) -> Result<(), String> {
    let conv = net.open_conv("ipifc").map_err(|e| e.to_string())?;
    for verb in cfg.verbs().into_iter().filter(|verb| verb.starts_with("bind ")) {
        net.write_str(&format!("{conv}/ctl"), &verb).map_err(|e| format!("{verb}: {e}"))?;
    }
    Ok(())
}

/// The donor's dhcpquery around doadd, on ONE held ipifc conv: bind,
/// the `add :: ::` preconfig (devip's accept-all marker, without which an
/// unaddressed interface has no source for the broadcast DISCOVER), the
/// DORA, `remove :: ::`, then the lease's address, route and ndb record.
pub fn dhcp_configure(
    net: &mut dyn NetFs,
    cfg: IfaceConfig,
    host: &str,
    xid: u32,
    transport: &mut dyn FnMut() -> Result<Box<dyn super::dhcp::DhcpTransport>, String>,
) -> Result<(IfaceConfig, super::dhcp::Lease), String> {
    let conv = net.open_conv("ipifc").map_err(|e| format!("dhcp: ipifc clone: {e}"))?;
    let ctl = format!("{conv}/ctl");
    for verb in cfg.verbs().into_iter().filter(|verb| verb.starts_with("bind ")) {
        net.write_str(&ctl, &verb).map_err(|e| format!("dhcp: {verb}: {e}"))?;
    }
    let mac = read_mac(net, &cfg.dev).unwrap_or(Mac([2, 0, 0, 0, 0, 1]));
    net.write_str(&ctl, DHCP_PRECONFIG_ADD).map_err(|e| format!("dhcp: {DHCP_PRECONFIG_ADD}: {e}"))?;
    let result = transport().and_then(|mut t| super::dhcp::dora(t.as_mut(), mac, host, xid));
    let _ = net.write_str(&ctl, DHCP_PRECONFIG_REMOVE);
    let (_, lease) = result.map_err(|e| format!("dhcp: {e}"))?;
    let cfg = config_from_lease(cfg, &lease, host);
    for verb in cfg.verbs().into_iter().filter(|verb| !verb.starts_with("bind ")) {
        net.write_str(&ctl, &verb).map_err(|e| format!("{verb}: {e}"))?;
    }
    for verb in cfg.route_verbs() {
        net.write_str("iproute", &verb).map_err(|e| format!("{verb}: {e}"))?;
    }
    if !cfg.ndb_record().is_empty() {
        net.write_str("ndb", &cfg.ndb_record()).map_err(|e| format!("ndb: {e}"))?;
    }
    Ok((cfg, lease))
}

pub const DHCP_PRECONFIG_ADD: &str = "add :: ::";
pub const DHCP_PRECONFIG_REMOVE: &str = "remove :: ::";

/// Apply the configuration to a live `/net`, one ctl write at a time.
pub fn apply(net: &mut dyn NetFs, cfg: &IfaceConfig) -> Result<String, String> {
    let conv = net.open_conv("ipifc").map_err(|e| e.to_string())?;
    for verb in cfg.verbs() {
        net.write_str(&format!("{conv}/ctl"), &verb).map_err(|e| format!("{verb}: {e}"))?;
    }
    for verb in cfg.route_verbs() {
        net.write_str("iproute", &verb).map_err(|e| format!("{verb}: {e}"))?;
    }
    if !cfg.ndb_record().is_empty() {
        net.write_str("ndb", &cfg.ndb_record()).map_err(|e| format!("ndb: {e}"))?;
    }
    Ok(conv)
}

/// A mask argument: `addr/len`, a bare length, or a dotted mask.
pub fn parse_mask(text: &str) -> Option<Ip> {
    if let Ok(prefix) = Prefix::parse(text)
        && text.contains('/') {
            return Some(prefix.mask());
        }
    if let Ok(len) = text.parse::<u8>()
        && len <= 32 {
            return Some(Prefix { addr: Ip::V4([0; 4]), len }.mask());
        }
    text.parse::<Ip>().ok()
}

/// The `ipconfig` usage line.
pub const USAGE: &str = "ipconfig [-6dDnNv] [-g gw] [-h host] [-m mtu] [-x mtpt] type dev [verb] [laddr [mask [raddr]]]";

/// `ipconfig`.
pub fn cmd_ipconfig(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "ghmxbco") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "ipconfig: {e}");
            let _ = writeln!(stderr, "{USAGE}");
            return 2;
        }
    };
    let Some(media) = a.operand(0) else {
        let _ = writeln!(stderr, "{USAGE}");
        return 2;
    };
    let Some(dev) = a.operand(1) else {
        let _ = writeln!(stderr, "{USAGE}");
        return 2;
    };
    let mut cfg = IfaceConfig {
        media: media.into(),
        dev: if media == "loopback" { String::new() } else { dev.into() },
        hostname: a.value('h').map(str::to_string),
        mtu: a.value('m').and_then(|m| number(m).ok()).map(|m| m as u16),
        gateway: a.value('g').and_then(|g| g.parse().ok()),
        ipv6: a.has('6'),
        ..IfaceConfig::default()
    };
    // `ipconfig type dev` with no address and no verb is the donor's DHCP
    // default (`main.c`'s doadd → dhcpquery); `-D` asks for it explicitly.
    let dhcp_by_default = a.operands.len() == 2 && media != "loopback";
    if a.has('D') || dhcp_by_default {
        let mtpt = a.value('x').unwrap_or("/net").to_string();
        let mut net = RealNet::new(mtpt.as_str());
        let host = cfg.hostname.clone().unwrap_or_else(|| "r9".into());
        let xid = std::process::id() ^ 0x4448_4350;
        let mut transport = || {
            super::dhcp::NetDhcpTransport::on(RealNet::new(mtpt.as_str()), "255.255.255.255")
                .map(|t| Box::new(t) as Box<dyn super::dhcp::DhcpTransport>)
        };
        match dhcp_configure(&mut net, cfg.clone(), &host, xid, &mut transport) {
            Ok((leased, lease)) => {
                cfg = leased;
                let _ = writeln!(stdout, "ipconfig: dhcp lease {}/{}", lease.ip, lease.lease_secs);
            }
            Err(e) => {
                let _ = writeln!(stderr, "ipconfig: {e}");
                return 1;
            }
        }
        if a.has('v') {
            for v in cfg.verbs().iter().chain(cfg.route_verbs().iter()) {
                let _ = writeln!(stdout, "{v}");
            }
        }
        return 0;
    } else {
        match a.operands.len() {
            2 => {}
            n if n >= 3 => {
                let verb = a.operand(2).filter(|v| {
                    ["add", "remove", "unbind", "try", "add6"].contains(v)
                });
                let base = if verb.is_some() { 3 } else { 2 };
                if verb == Some("unbind") {
                    // No address to add; the verb does the work below.
                } else {
                    let Some(laddr) = a.operand(base) else {
                        let _ = writeln!(stderr, "{USAGE}");
                        return 2;
                    };
                    let Ok(addr) = laddr.parse::<Ip>() else {
                        let _ = writeln!(stderr, "ipconfig: bad address {laddr}");
                        return 2;
                    };
                    cfg.laddr = Some(addr);
                    if let Some(m) = a.operand(base + 1) {
                        cfg.mask = parse_mask(m);
                    }
                    if let Some(r) = a.operand(base + 2) {
                        cfg.raddr = r.parse().ok();
                    }
                    if let Some(v) = verb
                        && v == "remove" {
                            let mut net = RealNet::new(a.value('x').unwrap_or("/net"));
                            let mask = cfg.mask.unwrap_or_else(|| class_mask(addr).mask());
                            let conv = match clone_conv(&mut net, "ipifc") {
                                Ok(c) => c,
                                Err(e) => {
                                    let _ = writeln!(stderr, "ipconfig: {e}");
                                    return 1;
                                }
                            };
                            if let Err(e) = net.write_str(&format!("{conv}/ctl"), &format!("remove {addr} {mask}")) {
                                let _ = writeln!(stderr, "ipconfig: remove: {e}");
                                return 1;
                            }
                            return 0;
                        }
                }
                if let Some(v) = verb
                    && v == "unbind" {
                        let mut net = RealNet::new(a.value('x').unwrap_or("/net"));
                        let conv = match clone_conv(&mut net, "ipifc") {
                            Ok(c) => c,
                            Err(e) => {
                                let _ = writeln!(stderr, "ipconfig: {e}");
                                return 1;
                            }
                        };
                        if let Err(e) = net.write_str(&format!("{conv}/ctl"), "unbind") {
                            let _ = writeln!(stderr, "ipconfig: unbind: {e}");
                            return 1;
                        }
                        return 0;
                    }
            }
            _ => {
                let _ = writeln!(stderr, "{USAGE}");
                return 2;
            }
        }
    }
    if a.has('v') || !a.has('N') && a.has('n') {
        for v in cfg.verbs().iter().chain(cfg.route_verbs().iter()) {
            let _ = writeln!(stdout, "{v}");
        }
        if !cfg.ndb_record().is_empty() {
            let _ = write!(stdout, "{}", cfg.ndb_record());
        }
    }
        if a.has('N') || a.has('n') {
            return 0;
        }
    let mut net = RealNet::new(a.value('x').unwrap_or("/net"));
    match apply(&mut net, &cfg) {
        Ok(conv) => {
            if a.has('v') {
                let _ = writeln!(stdout, "ipconfig: configured {conv}");
            }
            0
        }
        Err(e) => {
            let _ = writeln!(stderr, "ipconfig: {e}");
            1
        }
    }
}

/// Read an Ethernet address from `/net/etherN/addr`, or `/net/ether0/addr`.
pub fn read_mac(net: &mut dyn NetFs, dev: &str) -> Option<Mac> {
    let candidates = [dev.to_string(), "ether0".into(), "ether/0".into()];
    for dev in candidates {
        let path = if dev.ends_with("/addr") { dev } else { format!("{dev}/addr") };
        if let Ok(text) = net.read_str(&path)
            && let Ok(m) = Mac::parse(text.trim()) {
                return Some(m);
            }
    }
    None
}

/// `dhcpclient [-h host] [-s server] [-v]`: one DORA, printed as a lease.
pub fn cmd_dhcpclient(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "hsm") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "dhcpclient: {e}");
            return 2;
        }
    };
    let host = a.value('h').unwrap_or("r9");
    let server = a.value('s').unwrap_or("255.255.255.255");
    let mac = a.value('m').and_then(|m| Mac::parse(m).ok()).unwrap_or(Mac([2, 0, 0, 0, 0, 1]));
    let mut t = match super::dhcp::NetDhcpTransport::new(server) {
        Ok(t) => t,
        Err(e) => {
            let _ = writeln!(stderr, "dhcpclient: {e}");
            return 1;
        }
    };
    match super::dhcp::dora(&mut t, mac, host, std::process::id()) {
        Ok((_, lease)) => {
            let _ = writeln!(stdout, "ip={} mask={}", lease.ip, lease.mask.map(|m| m.to_string()).unwrap_or_default());
            for r in &lease.routers {
                let _ = writeln!(stdout, "gateway={r}");
            }
            for d in &lease.dns {
                let _ = writeln!(stdout, "dns={d}");
            }
            let _ = writeln!(stdout, "lease={}", lease.lease_secs);
            if let Some(d) = &lease.domain {
                let _ = writeln!(stdout, "domain={d}");
            }
            0
        }
        Err(e) => {
            let _ = writeln!(stderr, "dhcpclient: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netio::MockNet;

    #[test]
    fn verbs_are_in_the_donor_order() {
        let cfg = IfaceConfig {
            media: "ether".into(),
            dev: "/net/ether0".into(),
            laddr: Some("10.0.0.2".parse().unwrap()),
            mask: Some("255.255.255.0".parse().unwrap()),
            raddr: None,
            mtu: Some(1514),
            gateway: Some("10.0.0.1".parse().unwrap()),
            hostname: Some("host".into()),
            domain: Some("lab".into()),
            dns: vec!["10.0.0.53".parse().unwrap()],
            ipv6: true,
            routing: true,
        };
        assert_eq!(
            cfg.verbs(),
            vec![
                "bind ether /net/ether0",
                "add 10.0.0.2 255.255.255.0",
                "mtu 1514",
                "iprouting 1",
                "ra6 recvra 1",
            ]
        );
        assert_eq!(cfg.route_verbs(), vec!["add 0.0.0.0 0.0.0.0 10.0.0.1"]);
        assert_eq!(cfg.ndb_record(), "ip=10.0.0.2 sys=host dom=host.lab dns=10.0.0.53\n");
    }

    #[test]
    fn apply_writes_the_clone_and_ctl() {
        let mut net = MockNet::new();
        net.proto("ipifc");
        let cfg = IfaceConfig {
            media: "ether".into(),
            dev: "/net/ether0".into(),
            laddr: Some("10.0.0.2".parse().unwrap()),
            mask: Some("255.255.255.0".parse().unwrap()),
            ..IfaceConfig::default()
        };
        let conv = apply(&mut net, &cfg).unwrap();
        assert_eq!(conv, "ipifc/1");
        assert_eq!(net.read_str("ipifc/1/ctl").unwrap(), "add 10.0.0.2 255.255.255.0");
        assert!(net.get("ipifc/1/ctl").is_some());
    }

    /// A DHCP server on the far side of the transport.
    struct Server {
        table: super::super::dhcp::LeaseTable,
        replies: Vec<Vec<u8>>,
    }

    impl super::super::dhcp::DhcpTransport for Server {
        fn send(&mut self, packet: &[u8]) -> Result<(), String> {
            if let Some(r) = self.table.answer(packet, 0, "10.0.2.2".parse().unwrap()) {
                self.replies.push(r);
            }
            Ok(())
        }

        fn recv(&mut self, _timeout_ms: u64) -> Result<Vec<u8>, String> {
            if self.replies.is_empty() {
                return Err(super::super::dhcp::DHCP_TIMEOUT.into());
            }
            Ok(self.replies.remove(0))
        }
    }

    /// A server whose requests never reach the wire.
    struct Silent(Server);

    impl super::super::dhcp::DhcpTransport for Silent {
        fn send(&mut self, _packet: &[u8]) -> Result<(), String> {
            Ok(())
        }

        fn recv(&mut self, timeout_ms: u64) -> Result<Vec<u8>, String> {
            self.0.recv(timeout_ms)
        }
    }

    fn slirp() -> Server {
        let mut table = super::super::dhcp::LeaseTable::new(
            "10.0.2.15".parse().unwrap(),
            "10.0.2.30".parse().unwrap(),
            "255.255.255.0".parse().unwrap(),
            86400,
        );
        table.gateway = Some("10.0.2.2".parse().unwrap());
        table.dns = vec!["10.0.2.3".parse().unwrap()];
        Server { table, replies: Vec::new() }
    }

    fn ether() -> IfaceConfig {
        IfaceConfig { media: "ether".into(), dev: "/net/ether0".into(), ..IfaceConfig::default() }
    }

    fn ctl_writes(net: &MockNet) -> Vec<String> {
        net.log
            .iter()
            .map(|(p, d)| format!("{p}: {}", String::from_utf8_lossy(d)))
            .collect()
    }

    #[test]
    fn dhcp_preconfigures_one_ifc_conv_around_the_dora() {
        let mut net = MockNet::new();
        net.proto("ipifc");
        let mut made = 0;
        let mut transport = || {
            made += 1;
            Ok(Box::new(slirp()) as Box<dyn super::super::dhcp::DhcpTransport>)
        };
        let (cfg, lease) = dhcp_configure(&mut net, ether(), "r9", 7, &mut transport).unwrap();
        assert_eq!(made, 1);
        assert_eq!(lease.ip.to_string(), "10.0.2.15");
        assert_eq!(cfg.gateway.unwrap().to_string(), "10.0.2.2");
        assert_eq!(
            ctl_writes(&net),
            vec![
                "ipifc/1/ctl: bind ether /net/ether0",
                "ipifc/1/ctl: add :: ::",
                "ipifc/1/ctl: remove :: ::",
                "ipifc/1/ctl: add 10.0.2.15 255.255.255.0",
                "iproute: add 0.0.0.0 0.0.0.0 10.0.2.2",
                "ndb: ip=10.0.2.15 sys=r9 dns=10.0.2.3\n",
            ]
        );
    }

    #[test]
    fn a_failed_dora_still_removes_the_preconfig() {
        let mut net = MockNet::new();
        net.proto("ipifc");
        let mut transport = || {
            let mut s = slirp();
            s.table.leases.clear();
            Ok(Box::new(Silent(s)) as Box<dyn super::super::dhcp::DhcpTransport>)
        };
        let err = dhcp_configure(&mut net, ether(), "r9", 7, &mut transport).unwrap_err();
        assert!(err.contains("timeout"), "{err}");
        assert_eq!(
            ctl_writes(&net),
            vec!["ipifc/1/ctl: bind ether /net/ether0", "ipifc/1/ctl: add :: ::", "ipifc/1/ctl: remove :: ::"]
        );
    }

    #[test]
    fn a_lease_fills_the_config() {
        let lease = super::super::dhcp::Lease {
            ip: "10.0.0.50".parse().unwrap(),
            server: "10.0.0.1".parse().unwrap(),
            mask: Some("255.255.255.0".parse().unwrap()),
            routers: vec!["10.0.0.1".parse().unwrap()],
            dns: vec!["10.0.0.53".parse().unwrap()],
            domain: Some("lab".into()),
            lease_secs: 600,
        };
        let cfg = config_from_lease(IfaceConfig::default(), &lease, "host");
        assert_eq!(cfg.gateway.unwrap().to_string(), "10.0.0.1");
        assert!(cfg.ndb_record().contains("dns=10.0.0.53"));
    }

    #[test]
    fn dry_run_prints_the_verbs() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = cmd_ipconfig(
            &[
                "-n".into(),
                "ether".into(),
                "/net/ether0".into(),
                "add".into(),
                "10.0.0.2".into(),
                "255.255.255.0".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("bind ether /net/ether0"), "{text}");
        assert!(text.contains("add 10.0.0.2 255.255.255.0"), "{text}");
    }
}
