//! `ndb/cs` — the connection server's translation, without its threads.
//!
//! A dial string is `net!host!service`.  The connection server answers one
//! address per line in the same form with the host resolved and the service
//! numeric; [`dial_plan`] turns that answer into the clone/ctl pair a dialer
//! writes.

use crate::addr::{dial_text, Ip};
use crate::ndb::parse::Database;
use crate::ndb::serve::Query;

/// The services `cs` knows without consulting a database.
pub fn service_port(name: &str) -> Option<u16> {
    Some(match name {
        "echo" | "discard" => 7,
        "daytime" => 13,
        "ftp" => 21,
        "ssh" => 22,
        "telnet" => 23,
        "smtp" => 25,
        "time" => 37,
        "domain" | "dns" => 53,
        "bootp" | "bootps" => 67,
        "dhcp" | "bootpc" => 68,
        "tftp" => 69,
        "gopher" => 70,
        "finger" => 79,
        "http" | "www" => 80,
        "pop3" => 110,
        "ntp" => 123,
        "imap" | "imap4" => 143,
        "snmp" => 161,
        "ldap" => 389,
        "https" => 443,
        "submission" => 587,
        "syslog" => 514,
        "imaps" => 993,
        "pop3s" => 995,
        "mysql" => 3306,
        "rdp" => 3389,
        "postgres" | "postgresql" => 5432,
        "webcache" => 8080,
        "http-alt" => 8080,
        "irc" => 6667,
        "iscsi" => 3260,
        _ => return None,
    })
}

fn default_net(service: u16) -> &'static str {
    match service {
        53 | 69 | 67 | 68 | 123 | 161 | 514 => "udp",
        _ => "tcp",
    }
}

/// One translated address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translation {
    pub net: String,
    pub host: String,
    pub port: u16,
}

impl Translation {
    pub fn text(&self) -> String {
        format!("{}!{}!{}", self.net, self.host, self.port)
    }

    /// The write to the protocol's clone-opened `ctl`.
    pub fn connect(&self) -> String {
        format!("connect {}!{}", self.host, self.port)
    }
}

fn push_ip(out: &mut Vec<Ip>, value: &str) -> bool {
    match value.parse::<Ip>() {
        Ok(ip) => {
            out.push(ip);
            true
        }
        Err(_) => false,
    }
}

/// The connection server's own state.
#[derive(Debug, Clone)]
pub struct Cs {
    pub db: Database,
    pub local_sys: String,
    pub debug: bool,
}

impl Cs {
    pub fn new(db: Database, local_sys: impl Into<String>) -> Cs {
        Cs { db, local_sys: local_sys.into(), debug: false }
    }

    /// Translate one dial string; a request may name several networks
    /// separated by whitespace, as `dial` sends them.
    pub fn translate(&self, request: &str) -> Result<Vec<Translation>, String> {
        let request = request.trim();
        if request.is_empty() {
            return Err("empty translation request".into());
        }
        let fields: Vec<&str> = request.split('!').collect();
        let (net, host, service) = match fields.as_slice() {
            [net, host, service] => (*net, *host, *service),
            [host, service] => ("net", *host, *service),
            _ => return Err(format!("malformed dial string: {request}")),
        };
        let service = service.trim();
        if service.is_empty() {
            return Err("missing service".into());
        }
        let port = if service == "*" {
            0
        } else if let Ok(p) = service.parse::<u16>() {
            p
        } else {
            service_port(service).ok_or_else(|| format!("unknown service: {service}"))?
        };
        let net = match net {
            "" | "net" => default_net(port).to_string(),
            "tcp" | "udp" | "icmp" | "icmpv6" => net.to_string(),
            other => return Err(format!("unknown network: {other}")),
        };
        if net == "icmp" || net == "icmpv6" {
            let host = self.resolve_host(host)?;
            return Ok(vec![Translation { net, host: host.to_string(), port: 1 }]);
        }
        let hosts = self.resolve_hosts(host)?;
        Ok(hosts
            .into_iter()
            .map(|h| Translation { net: net.clone(), host: h.to_string(), port })
            .collect())
    }

    fn resolve_hosts(&self, host: &str) -> Result<Vec<Ip>, String> {
        let host = host.trim();
        if let Some(attr) = host.strip_prefix('$') {
            let vals = self.db.ipinfo("sys", &self.local_sys, &[attr.to_string()]);
            let mut out: Vec<Ip> = Vec::new();
            for (_, v) in vals {
                if push_ip(&mut out, &v) {
                    continue;
                }
                if let Ok(mut more) = self.resolve_hosts(&v) {
                    out.append(&mut more);
                }
            }
            if out.is_empty() {
                return Err(format!("no value for metaname ${attr}"));
            }
            return Ok(out);
        }
        if let Ok(ip) = host.parse::<Ip>() {
            return Ok(vec![ip]);
        }
        let mut out = Vec::new();
        for t in &self.db.tuples {
            let named = t.values("sys").any(|v| v == host)
                || t.values("dom").any(|v| v == host)
                || t.get("ipnet") == Some(host);
            if named
                && let Some(ip) = t.get("ip").and_then(|v| v.parse().ok()) {
                    out.push(ip);
                }
        }
        if out.is_empty() {
            return Err(format!("no translation for host: {host}"));
        }
        out.dedup();
        Ok(out)
    }

    fn resolve_host(&self, host: &str) -> Result<Ip, String> {
        self.resolve_hosts(host)?.into_iter().next().ok_or_else(|| format!("no address for {host}"))
    }
}

impl Query for Cs {
    fn name(&self) -> &str {
        "cs"
    }

    fn answer(&mut self, request: &str) -> r9_9p::Result<Vec<String>> {
        match self.translate(request) {
            Ok(ts) => Ok(ts.into_iter().map(|t| t.text()).collect()),
            Err(e) => {
                if self.debug {
                    eprintln!("cs: {request}: {e}");
                }
                Err(e)
            }
        }
    }
}

/// The clone path and ctl write a dialer uses for a translation.
pub fn dial_plan(t: &Translation) -> (String, String) {
    (format!("{}/clone", t.net), t.connect())
}

/// A normalised `tcp!host!port` from a translation (for printing).
pub fn translated_line(db: &Database, local_sys: &str, request: &str) -> Result<String, String> {
    Cs::new(db.clone(), local_sys).translate(request).map(|ts| {
        ts.into_iter().map(|t| t.text()).collect::<Vec<_>>().join("\n")
    })
}

/// A dial text with the bracket form when the host is v6.
pub fn plan_text(t: &Translation) -> String {
    format!("{}!{}", t.net, dial_text(&t.host, &t.port.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DB: &str = "\
ip=10.0.0.1 sys=local dom=local.lab
\textra=mail.lab
ipnet=lab ip=10.0.0.0 ipmask=255.255.255.0
\tdns=10.0.0.53
ip=10.0.0.9 sys=mail dom=mail.lab
";

    fn cs() -> Cs {
        Cs::new(Database::parse(DB).unwrap(), "local")
    }

    #[test]
    fn names_become_addresses_and_services_ports() {
        let t = cs().translate("tcp!mail!smtp").unwrap();
        assert_eq!(t[0].text(), "tcp!10.0.0.9!25");
        assert_eq!(t[0].connect(), "connect 10.0.0.9!25");
        assert_eq!(dial_plan(&t[0]).0, "tcp/clone");
    }

    #[test]
    fn net_defaults_by_service() {
        assert_eq!(cs().translate("net!mail!dns").unwrap()[0].net, "udp");
        assert_eq!(cs().translate("net!mail!http").unwrap()[0].net, "tcp");
    }

    #[test]
    fn metanames_use_the_local_system() {
        let t = cs().translate("tcp!$extra!smtp").unwrap();
        assert_eq!(t[0].host, "10.0.0.9");
        let dns = cs().translate("tcp!$dns!domain").unwrap();
        assert_eq!(dns[0].host, "10.0.0.53");
    }

    #[test]
    fn literals_and_bad_input() {
        assert_eq!(cs().translate("tcp!192.0.2.1!80").unwrap()[0].host, "192.0.2.1");
        assert!(cs().translate("tcp!nowhere!80").is_err());
        assert!(cs().translate("tcp!mail").is_err());
        assert!(cs().translate("tcp!mail!nosuchservice").is_err());
    }
}
