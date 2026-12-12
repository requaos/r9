//! `ip/` — configuration and diagnostics over the `/net` file surface.

pub mod config;
pub mod dhcp;
pub mod icmp;
pub mod ipv6;
pub mod misc;
pub mod netstat;
pub mod pppoe;
pub mod pptp;
pub mod snoopy;

use std::io::{BufRead, Write};

use crate::cli::Args;

/// Run one of the IP tools; `None` when the name is not this family's.
pub fn run(
    tool: &str,
    args: &[String],
    stdin: &mut dyn BufRead,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Option<i32> {
    let _ = stdin;
    Some(match tool {
        "ipconfig" => config::cmd_ipconfig(args, stdout, stderr),
        "dhcpclient" => config::cmd_dhcpclient(args, stdout, stderr),
        "dhcpd" => misc::cmd_dhcpd(args, stderr),
        "dhcpleases" => misc::cmd_dhcpleases(args, stdout, stderr),
        "linklocal" => misc::cmd_linklocal(args, stdout, stderr),
        "ping" => icmp::cmd_ping(args, false, stdout, stderr),
        "gping" => icmp::cmd_ping(args, true, stdout, stderr),
        "traceroute" => icmp::cmd_traceroute(args, stdout, stderr),
        "udpecho" => icmp::cmd_udpecho(args, stderr),
        "hogports" => misc::cmd_hogports(args, stdout, stderr),
        "wol" => misc::cmd_wol(args, stdout, stderr),
        "snoopy" => snoopy::cmd_snoopy(args, stdout, stderr),
        "netstat" => netstat::cmd_netstat(args, stdout, stderr),
        "rarpd" => misc::cmd_rarpd(args, stdout, stderr),
        "6in4" => misc::cmd_sixin4(args, stdout, stderr),
        "ppp" => misc::cmd_ppp(args, stdout, stderr),
        "pppoe" => pppoe::cmd_pppoe(args, stdout, stderr),
        "pptp" => pptp::cmd_pptp(args, stdout, stderr),
        "pptpd" => pptp::cmd_pptpd(args, stdout, stderr),
        _ => return None,
    })
}

/// The names this family answers to, for `-l`.
pub const TOOLS: &[&str] = &[
    "ipconfig", "dhcpclient", "dhcpd", "dhcpleases", "linklocal", "ping", "gping", "traceroute",
    "udpecho", "hogports", "wol", "snoopy", "netstat", "rarpd", "6in4", "ppp", "pppoe", "pptp",
    "pptpd",
];

/// A helper shared by the tools that want `-l` to list their family.
pub fn list(args: &[String]) -> bool {
    matches!(args.first().map(String::as_str), Some("-l") | Some("--list"))
}

#[allow(dead_code)]
fn _assert_tool_names() {
    let _ = Args::parse(&[], "");
}
