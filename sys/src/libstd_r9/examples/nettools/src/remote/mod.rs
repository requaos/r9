//! `remote/` — listeners, sessions, remote execution, terminal protocols
//! and the encrypted tunnels.

pub mod aan;
pub mod con;
pub mod dialtools;
pub mod exec;
pub mod listen;
pub mod ninep;
pub mod rlogin;
pub mod ssh2;
pub mod telnet;
pub mod tls;

use std::io::{BufRead, Read, Write};

/// Run one of the remote tools; `None` when the name is not this family's.
pub fn run(
    tool: &str,
    args: &[String],
    stdin: &mut dyn BufRead,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Option<i32> {
    let mut source = stdin;
    Some(match tool {
        "listen" => listen::cmd_listen(args, stderr),
        "listen1" => listen::cmd_listen1(args, stderr),
        "aan" => aan::cmd_aan(args, stdout, stderr),
        "import" => exec::cmd_import(args, stdout, stderr),
        "rx" => exec::cmd_rx(args, &mut source, stdout, stderr),
        "rexexec" => exec::cmd_rexexec(args, stderr),
        "telnet" => telnet::cmd_telnet(args, &mut source, stdout, stderr),
        "telnetd" => telnet::cmd_telnetd(args, stderr),
        "rlogind" => rlogin::cmd_rlogind(args, stderr),
        "con" => con::cmd_con(args, &mut source, stdout, stderr),
        "hayes" => con::cmd_hayes(args, stdout, stderr),
        "xms" => con::cmd_xms(args, &mut source, stdout, stderr),
        "xmr" => con::cmd_xmr(args, &mut source, stdout, stderr),
        "at" => dialtools::cmd_at(args, stdout, stderr),
        "drain" => dialtools::cmd_drain(args, &mut source, stdout, stderr),
        "expect" => dialtools::cmd_expect(args, &mut source, stdout, stderr),
        "pass" => dialtools::cmd_pass(args, &mut source, stdout, stderr),
        "tlsclient" => tls::cmd_tlsclient(args, &mut source, stdout, stderr),
        "tlssrv" => tls::cmd_tlssrv(args, stderr),
        "ssh2" => ssh2::cmd_ssh2(args, stdout, stderr),
        _ => return None,
    })
}

/// The names this family answers to, for `-l`.
pub const TOOLS: &[&str] = &[
    "listen", "listen1", "aan", "import", "rx", "rexexec", "telnet", "telnetd", "rlogind", "con",
    "hayes", "xms", "xmr", "at", "drain", "expect", "pass", "tlsclient", "tlssrv", "ssh2",
];

#[allow(dead_code)]
fn _read_bound(_: &mut dyn Read) {}
