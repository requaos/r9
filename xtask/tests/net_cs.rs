//! The r9 `net` backend's name lookup, read on the host (H20.7): the
//! request `dial(2)` writes to `/net/cs`, the translations it reads back,
//! and the literal the kernel takes when there is no connection server.
//!
//! Run with `cargo test -p xtask --test net_cs`.

mod vec {
    pub use std::vec::Vec;
}
mod net {
    pub use std::net::*;
}
mod io {
    pub use std::io::*;
}

#[path = "../../sys/src/libstd_r9/overlay/files/std/src/sys/net/connection/r9/cs.rs"]
mod cs;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

fn v4(a: u8, b: u8, c: u8, d: u8, port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(a, b, c, d)), port)
}

#[test]
fn the_request_is_tcp_host_port() {
    assert_eq!(cs::request("plan9.example", 564), b"tcp!plan9.example!564");
    assert_eq!(cs::request("h", 0), b"tcp!h!0");
    assert_eq!(cs::request("h", 65535), b"tcp!h!65535");
    assert_eq!(cs::PATH, b"/net/cs\0");
    assert_eq!(cs::REPLY_MAX, 64 * 80, "dial.c's Maxcsreply");
}

#[test]
fn the_donors_records_are_translated() {
    let reply = b"/net/tcp/clone 135.104.9.78!25\n/net/tcp/clone 2620:0:dc0:1805::29!25\n";
    let want = vec![
        v4(135, 104, 9, 78, 25),
        SocketAddr::new(IpAddr::V6("2620:0:dc0:1805::29".parse().unwrap()), 25),
    ];
    assert_eq!(cs::translations(reply), want);
}

#[test]
fn a_records_flags_are_ignored() {
    assert_eq!(
        cs::translations(b"/net/il/clone 10.0.0.1!17008!fasttimeout"),
        vec![v4(10, 0, 0, 1, 17008)]
    );
}

#[test]
fn r9s_net_host_port_lines_are_translated() {
    assert_eq!(
        cs::translations(b"tcp!10.0.0.9!80\ntcp!10.0.0.10!80"),
        vec![v4(10, 0, 0, 9, 80), v4(10, 0, 0, 10, 80)]
    );
}

#[test]
fn duplicates_blanks_and_junk_are_dropped() {
    let reply = b"\n/net/tcp/clone 1.2.3.4!80\n/net/udp/clone 1.2.3.4!80\ngarbage\n/net/tcp/clone host!80\n";
    assert_eq!(cs::translations(reply), vec![v4(1, 2, 3, 4, 80)]);
    assert!(cs::translations(b"").is_empty());
    assert!(cs::translations(b"/net/tcp/clone 1.2.3.4!http").is_empty());
}

#[test]
fn the_literal_is_the_kernels_parseip() {
    assert_eq!(cs::literal("127.1"), Some(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
    assert_eq!(cs::literal("10.1.2"), Some(IpAddr::V4(Ipv4Addr::new(10, 1, 0, 2))));
    assert_eq!(cs::literal("2130706433"), Some(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
    assert_eq!(cs::literal("1.2.3.4"), Some(IpAddr::V4(Ipv4Addr::new(1, 2, 3, 4))));
    assert_eq!(cs::literal("[::1]"), Some(IpAddr::V6(Ipv6Addr::LOCALHOST)));
    assert_eq!(cs::literal("::ffff:1.2.3.4"), Some(IpAddr::V4(Ipv4Addr::new(1, 2, 3, 4))));
    for refused in
        ["", "localhost", "1.2.3.4.5", "256.1.1.1", "1.16777216", "1.2.65536", "1..2", "a.b"]
    {
        assert_eq!(cs::literal(refused), None, "{refused}");
    }
}

#[test]
fn an_untranslated_name_is_not_found_not_unsupported() {
    assert_eq!(cs::UNTRANSLATED, std::io::ErrorKind::NotFound);
}
