//! `nettools` — Plan 9's networking, IP, NDB and web userland in one
//! multi-call binary, in safe Rust over `/net` and `std::net`.
//!
//! The tools are grouped as the phase inventory groups them: `ip/`
//! (configuration and diagnostics), `ndb/` (the network database and its
//! resolvers), `remote/` (listeners, sessions, terminals and tunnels) and
//! `web/` (HTTP, FTP, TFTP and iSCSI).  Every wire format and every
//! control string is a pure core with host tests; the command functions
//! put it on `/net`, a socket or standard streams.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

pub mod addr;
pub mod cli;
pub mod ip;
pub mod ndb;
pub mod netio;
pub mod remote;
pub mod web;

use std::io::{BufRead, Write};

/// Every tool name this binary answers to.
pub const TOOLS: &[&str] = &[
    // ip/
    "ipconfig", "dhcpclient", "dhcpd", "dhcpleases", "linklocal", "ping", "gping", "traceroute",
    "udpecho", "hogports", "wol", "snoopy", "netstat", "rarpd", "6in4", "ppp", "pppoe", "pptp",
    "pptpd",
    // ndb/
    "query", "ipquery", "mkdb", "mkhash", "mkhosts", "inform", "csquery", "dnsquery", "dnsdebug",
    "cs", "dns", "dnstcp",
    // remote/
    "listen", "listen1", "aan", "import", "rx", "rexexec", "telnet", "telnetd", "rlogind", "con",
    "hayes", "xms", "xmr", "at", "drain", "expect", "pass", "tlsclient", "tlssrv", "ssh2",
    // web/
    "hget", "httpfile", "webfs", "webfsget", "webcookies", "httpd", "imagemap", "man2html",
    "webls", "websocket", "save", "wikipost", "netlib_find", "netlib_history", "ftpd", "ftpfs",
    "tftpd", "iscsisrv",
];

/// The names the boot images gave Harvey's tools, kept as aliases: the
/// chain-family images stage `ip/ipconfig` as `hipconfig`, and the mesh
/// gates typed that name.
pub const IMAGE_ALIASES: &[(&str, &str)] = &[("hipconfig", "ipconfig")];

/// The tool `name` runs: itself when it is one, an image alias, or any
/// `h<tool>` the images stage (`hcs`, `hdns`, `hlisten1`, …).
pub fn canonical(name: &str) -> Option<&str> {
    if TOOLS.contains(&name) {
        return Some(name);
    }
    if let Some((_, tool)) = IMAGE_ALIASES.iter().find(|(alias, _)| *alias == name) {
        return Some(tool);
    }
    name.strip_prefix('h').filter(|tool| TOOLS.contains(tool))
}

/// Dispatch `tool`; the exit status is Plan 9's (0 success, 1 failure,
/// 2 usage).
pub fn run(
    tool: &str,
    args: &[String],
    stdin: &mut dyn BufRead,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    if let Some(code) = ip::run(tool, args, stdin, stdout, stderr) {
        return code;
    }
    if let Some(code) = ndb::run(tool, args, stdin, stdout, stderr) {
        return code;
    }
    if let Some(code) = remote::run(tool, args, stdin, stdout, stderr) {
        return code;
    }
    if let Some(code) = web::run(tool, args, stdin, stdout, stderr) {
        return code;
    }
    let _ = writeln!(stderr, "nettools: unknown tool {tool}");
    2
}

/// The tools of one family, for a family's `-l`.
pub fn family(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "ip" => ip::TOOLS,
        "ndb" => ndb::TOOLS,
        "remote" => remote::TOOLS,
        "web" => web::TOOLS,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_is_dispatched() {
        let mut stdin = std::io::Cursor::new(Vec::new());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run("not-a-tool", &[], &mut stdin, &mut out, &mut err);
        assert_eq!(code, 2);
        assert!(String::from_utf8_lossy(&err).contains("unknown tool"));
        for tool in TOOLS {
            assert!(family_for(tool).is_some(), "{tool} is in no family");
        }
    }

    #[test]
    fn the_images_h_prefixed_names_are_aliases() {
        assert_eq!(canonical("ipconfig"), Some("ipconfig"));
        assert_eq!(canonical("hipconfig"), Some("ipconfig"));
        assert_eq!(canonical("hget"), Some("hget"));
        assert_eq!(canonical("hcs"), Some("cs"));
        assert_eq!(canonical("hdns"), Some("dns"));
        assert_eq!(canonical("hlisten1"), Some("listen1"));
        assert_eq!(canonical("h6in4"), Some("6in4"));
        assert_eq!(canonical("hnotatool"), None);
        for (alias, tool) in IMAGE_ALIASES {
            assert!(!TOOLS.contains(alias), "{alias} is a tool of its own");
            assert!(TOOLS.contains(tool), "{tool} is not a tool");
        }
    }

    fn family_for(tool: &str) -> Option<&'static [&'static str]> {
        ["ip", "ndb", "remote", "web"]
            .into_iter()
            .map(|f| family(f).unwrap())
            .find(|tools| tools.contains(&tool))
    }

    #[test]
    fn families_cover_every_tool() {
        let mut all = Vec::new();
        for family in ["ip", "ndb", "remote", "web"] {
            all.extend_from_slice(family_tools(family));
        }
        all.sort_unstable();
        let mut tools = TOOLS.to_vec();
        tools.sort_unstable();
        assert_eq!(all, tools);
    }

    fn family_tools(name: &str) -> &'static [&'static str] {
        family(name).unwrap()
    }
}
