//! `web/` — HTTP, FTP, TFTP and iSCSI clients, servers and filesystems.

pub mod aux;
pub mod fs;
pub mod ftp;
pub mod http;
pub mod iscsi;

pub use ftp::*;

use std::io::{BufRead, Write};

/// Run one of the web tools; `None` when the name is not this family's.
pub fn run(
    tool: &str,
    args: &[String],
    stdin: &mut dyn BufRead,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Option<i32> {
    Some(match tool {
        "hget" => http::cmd_hget(args, stdout, stderr),
        "httpfile" => fs::cmd_httpfile(args, stderr),
        "webfs" => fs::cmd_webfs(args, stderr),
        "webfsget" => http::cmd_webfsget(args, stdout, stderr),
        "webcookies" => http::cmd_webcookies(args, stdout, stderr),
        "httpd" => http::cmd_httpd(args, stderr),
        "imagemap" => aux::cmd_imagemap(args, stdout, stderr),
        "man2html" => aux::cmd_man2html(args, stdin, stdout, stderr),
        "webls" => aux::cmd_webls(args, stdout, stderr),
        "websocket" => aux::cmd_websocket(args, stdout, stderr),
        "save" => aux::cmd_save(args, stdin, stdout, stderr),
        "wikipost" => aux::cmd_wikipost(args, stdin, stdout, stderr),
        "netlib_find" => aux::cmd_netlib_find(args, stdout, stderr),
        "netlib_history" => aux::cmd_netlib_history(args, stdout, stderr),
        "ftpd" => ftp::cmd_ftpd(args, stderr),
        "ftpfs" => ftp::cmd_ftpfs(args, stderr),
        "tftpd" => ftp::cmd_tftpd(args, stderr),
        "iscsisrv" => iscsi::cmd_iscsisrv(args, stderr),
        _ => return None,
    })
}

/// The names this family answers to, for `-l`.
pub const TOOLS: &[&str] = &[
    "hget", "httpfile", "webfs", "webfsget", "webcookies", "httpd", "imagemap", "man2html",
    "webls", "websocket", "save", "wikipost", "netlib_find", "netlib_history", "ftpd", "ftpfs",
    "tftpd", "iscsisrv",
];
