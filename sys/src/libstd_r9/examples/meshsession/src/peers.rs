//! Which mesh node a host is: the `node=<hex>` a client's factotum needs
//! for the server's pinned key, found from the domain's tree.
//!
//! `domctl issue-cert` names a peer `/n/dom/<dom>/peers/<node>.cert` by its
//! node id alone, and `discover` projects every beacon it has verified
//! (factotum checked the beacon's signature, certificate and the CRL) as
//! `/n/dom/<dom>/services/<class>/<instance>/<node>`, a file of
//! `node=`, `endpoint=<ip>!<port>`, `status=` and `serial=` lines.  A host
//! is resolved to its addresses, the projections whose endpoint is one of
//! them name the node, and the node must have a certificate in `peers/`.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

/// The domain's tree.
pub fn dom_root(dom: &str) -> PathBuf {
    PathBuf::from(format!("/n/dom/{dom}"))
}

/// 32 hex digits: a node id.
pub fn is_node_hex(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The address an `endpoint=` line names (`10.0.0.2!564`, `[fe80::1]!564`).
fn endpoint_ip(endpoint: &str) -> Option<IpAddr> {
    let host = endpoint.rsplit_once('!').map(|(h, _)| h).unwrap_or(endpoint);
    host.trim_start_matches('[').trim_end_matches(']').parse().ok()
}

/// One projection: its node and endpoint address, unless it is dead.
fn projection(text: &str) -> Option<(String, IpAddr)> {
    let field = |name: &str| {
        text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('=')).map(str::trim)
    };
    if field("status") == Some("dead") {
        return None;
    }
    let node = field("node").filter(|n| is_node_hex(n))?.to_ascii_lowercase();
    Some((node, endpoint_ip(field("endpoint")?)?))
}

fn dirs(path: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(path)
        .map(|it| it.filter_map(|e| e.ok()).map(|e| e.path()).collect())
        .unwrap_or_default()
}

/// The node `host` is in the domain at `root`: `host` itself when it is a
/// node id, else the one certified node whose projected endpoint is one of
/// `addrs`.
pub fn lookup_node(root: &Path, host: &str, addrs: &[IpAddr]) -> Result<String, String> {
    if is_node_hex(host) {
        return Ok(host.to_ascii_lowercase());
    }
    let mut found = BTreeSet::new();
    for class in dirs(&root.join("services")) {
        for instance in dirs(&class) {
            for file in dirs(&instance) {
                let Ok(text) = std::fs::read_to_string(&file) else {
                    continue;
                };
                if let Some((node, ip)) = projection(&text)
                    && addrs.contains(&ip)
                    && root.join("peers").join(format!("{node}.cert")).is_file()
                {
                    found.insert(node);
                }
            }
        }
    }
    let hint = "; give -k node=<hex>";
    match found.len() {
        1 => Ok(found.pop_first().expect("one")),
        0 => Err(format!("no certified mesh node for {host} in {}/services{hint}", root.display())),
        _ => Err(format!(
            "{host} is several mesh nodes ({}){hint}",
            found.into_iter().collect::<Vec<_>>().join(" ")
        )),
    }
}

/// `host`'s addresses: a literal, or the system's resolver.
pub fn host_addrs(host: &str) -> Vec<IpAddr> {
    use std::net::ToSocketAddrs;
    if let Ok(ip) = host.trim_start_matches('[').trim_end_matches(']').parse() {
        return vec![ip];
    }
    (host, 0u16).to_socket_addrs().map(|it| it.map(|a| a.ip()).collect()).unwrap_or_default()
}

/// A keyspec with `node=` filled in for `host` when it has none.
pub fn with_node(
    keyspec: &str,
    root: &Path,
    host: &str,
    addrs: &[IpAddr],
) -> Result<String, String> {
    if keyspec.split_whitespace().any(|w| w.starts_with("node=")) {
        return Ok(keyspec.to_string());
    }
    let node = lookup_node(root, host, addrs)?;
    Ok(format!("{keyspec} node={node}").trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "00112233445566778899aabbccddeeff";
    const B: &str = "ffeeddccbbaa99887766554433221100";

    fn tree(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("meshsession-peers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("peers")).unwrap();
        root
    }

    fn certify(root: &Path, node: &str) {
        std::fs::write(root.join("peers").join(format!("{node}.cert")), [0u8; 152]).unwrap();
    }

    fn project(root: &Path, class: &str, node: &str, endpoint: &str, status: &str) {
        let dir = root.join("services").join(class).join("0");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(node),
            format!("node={node}\nendpoint={endpoint}\nstatus={status}\nserial=7\n"),
        )
        .unwrap();
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn a_host_is_the_certified_node_projected_at_its_address() {
        let root = tree("one");
        certify(&root, A);
        project(&root, "cpu", A, "10.0.0.2!564", "healthy");
        project(&root, "gpu", A, "10.0.0.2!17020", "unhealthy");
        project(&root, "cpu", B, "10.0.0.3!564", "healthy");
        assert_eq!(lookup_node(&root, "cpu1", &[ip("10.0.0.2")]), Ok(A.to_string()));
        assert_eq!(
            with_node("dom=lab.r9", &root, "cpu1", &[ip("10.0.0.2")]),
            Ok(format!("dom=lab.r9 node={A}"))
        );
        assert_eq!(with_node("node=ab", &root, "cpu1", &[]), Ok("node=ab".to_string()));
        assert_eq!(lookup_node(&root, &A.to_uppercase(), &[]), Ok(A.to_string()), "a node id");
        let err = lookup_node(&root, "cpu2", &[ip("10.0.0.3")]).unwrap_err();
        assert!(
            err.contains("no certified mesh node for cpu2") && err.contains("-k node="),
            "{err}"
        );
    }

    #[test]
    fn a_dead_or_ambiguous_projection_names_no_node() {
        let root = tree("two");
        certify(&root, A);
        certify(&root, B);
        project(&root, "cpu", A, "[fe80::1]!564", "dead");
        assert!(lookup_node(&root, "h", &[ip("fe80::1")]).is_err(), "dead");
        project(&root, "cpu", B, "[fe80::1]!564", "healthy");
        assert_eq!(lookup_node(&root, "h", &[ip("fe80::1")]), Ok(B.to_string()));
        project(&root, "gpu", A, "[fe80::1]!17020", "healthy");
        let err = lookup_node(&root, "h", &[ip("fe80::1")]).unwrap_err();
        assert!(err.contains("several mesh nodes") && err.contains(A) && err.contains(B), "{err}");
        assert_eq!(host_addrs("10.1.2.3"), [ip("10.1.2.3")]);
        assert_eq!(host_addrs("[fe80::1]"), [ip("fe80::1")]);
    }
}
