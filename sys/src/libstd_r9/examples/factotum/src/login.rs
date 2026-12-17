//! Mesh-native login, the client half (LOGIN-MESH-DESIGN §5, step 5).
//!
//! A login never holds a private key.  It hands factotum the user's vault
//! path and passphrase (`ctl unlock vault= user= !passphrase=`), and
//! factotum does every check: the cert is CA-signed, binds its key and is
//! not revoked, it is a USER cert, and the directory names its uid with
//! exactly the typed name (owner Q1).  What happens next depends on the
//! machine (owner Q3):
//!
//! - **terminal** ([`terminal_login`], fbcons): the user's keys go into the
//!   boot factotum and `#c/hostowner` becomes the user before rio starts.
//! - **CPU console** ([`console_login`], `auth/login`): the keys go into a
//!   per-user factotum.  A loopback `noise_ik` handshake (the user factotum
//!   as client, the hostowner's as `role=server need=user`) gives the
//!   hostowner factotum the AuthInfo to mint a `hostowner@user`
//!   capability, and the caller writes it to `#¤/capuse`.  The hostowner
//!   stays the machine.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};

use crypto::cert::MeshCert;
use crypto::userdir::valid_name;
use r9_cmdlib::quote;

use crate::attr::AttrList;
use crate::keyring::zeroize_string;
use crate::proto::noise_ik::unhex;
use crate::vault::{E_NO_ENTRY, E_NOT_USER, E_OTHER_NAME, v2};
use crate::wire::AuthInfo;

/// The per-user vault, `/usr/<user>/lib/mesh.vault` (LOGIN-MESH-DESIGN §5a).
pub fn vault_path(user: &str) -> String {
    format!("/usr/{user}/lib/mesh.vault")
}

/// The public mesh keys a login factotum needs (`mesh_ca`, `mesh_users`,
/// `mesh_crl`): one ctl line each, never a `!` field.
pub const LOGIN_KEYS: &str = "/adm/mesh/login.keys";

/// The console session's environment for `auxtools newns`: `factotum` names
/// the per-user factotum's post, which newns holds across its rfork and
/// mounts before `/mnt` ahead of the namespace file's mesh lines.
pub fn session_env(user: &str, srv: &str) -> [(&'static str, String); 4] {
    [
        ("service", "con".into()),
        ("user", user.into()),
        ("home", format!("/usr/{user}")),
        ("factotum", format!("/srv/{srv}")),
    ]
}

/// What a stale or unreadable CRL means for the user (owner Q5).
pub const STALE_CRL_WARNING: &str =
    "warning: revocation list unavailable; mesh dials refused until it is refreshed";

/// A factotum seen through its files: `ctl` and `rpc` conversations.
pub trait FactotumIo {
    /// Write one line to `ctl`.
    fn ctl_write(&mut self, line: &str) -> Result<(), String>;
    /// Read the whole `ctl` key listing.
    fn ctl_read(&mut self) -> Result<String, String>;
    /// Open an `rpc` conversation.
    fn rpc_open(&mut self) -> Result<usize, String>;
    /// One rpc on conversation `conv`: write `request`, read the reply.
    fn rpc(&mut self, conv: usize, request: &[u8]) -> Result<Vec<u8>, String>;
}

/// A login refusal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoginError {
    /// Bad name, no vault or wrong passphrase: the same answer for each.
    Incorrect,
    /// The directory has no entry for the cert's uid under this name.
    NotInDirectory(String),
    /// The vault's certificate is a node certificate.
    NotUser(String),
    /// The certificate is revoked.
    Revoked(String),
    /// Anything else.
    Other(String),
}

impl core::fmt::Display for LoginError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Incorrect => f.write_str("login incorrect"),
            Self::NotInDirectory(u) => write!(f, "{u}: not in the domain user directory"),
            Self::NotUser(u) => write!(f, "{u}: not a user certificate"),
            Self::Revoked(u) => write!(f, "{u}: certificate revoked"),
            Self::Other(e) => f.write_str(e),
        }
    }
}

/// A successful unlock.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoginOk {
    /// The user.
    pub user: String,
    /// The CRL could not be read (owner Q5: local login proceeds, warn).
    pub crl_stale: bool,
}

fn classify(user: &str, err: &str) -> LoginError {
    if err.contains(E_NO_ENTRY) || err.contains(E_OTHER_NAME) {
        LoginError::NotInDirectory(user.to_string())
    } else if err.contains(E_NOT_USER) || err.contains("refuses a node certificate") {
        LoginError::NotUser(user.to_string())
    } else if err.contains("Revoked") {
        LoginError::Revoked(user.to_string())
    } else if err.contains("wrong passphrase")
        || err.contains("vault format")
        || err.starts_with(&vault_path(user))
    {
        // No vault and a wrong passphrase read the same, as in Harvey.
        LoginError::Incorrect
    } else {
        LoginError::Other(err.to_string())
    }
}

/// Load the public login keys: comments and blank lines are skipped and a
/// line carrying a `!` field is refused (secrets live only in vaults).
pub fn load_public_keys(io: &mut impl FactotumIo, text: &str) -> Result<usize, String> {
    let lines: Vec<&str> =
        text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    for line in &lines {
        if !line.starts_with("key ")
            || AttrList::parse(line).iter().any(|a| a.name.starts_with('!'))
        {
            return Err(format!("{LOGIN_KEYS}: only public key lines: {line}"));
        }
    }
    for line in &lines {
        io.ctl_write(line)?;
    }
    Ok(lines.len())
}

/// Unlock `user`'s vault into `io` under the login checks.
pub fn unlock(
    io: &mut impl FactotumIo,
    user: &str,
    passphrase: &str,
) -> Result<LoginOk, LoginError> {
    if !valid_name(user) {
        return Err(LoginError::Incorrect);
    }
    let mut line = format!(
        "unlock vault={} user={} !passphrase={}",
        quote(&vault_path(user)),
        quote(user),
        quote(passphrase)
    );
    let result = io.ctl_write(&line);
    zeroize_string(&mut line);
    if let Err(e) = result {
        return Err(classify(user, &e));
    }
    let listing = io.ctl_read().map_err(LoginError::Other)?;
    let tag = format!("user={}", quote(user));
    let crl_stale = listing.lines().any(|l| {
        l.contains("proto=mesh_id") && l.split(' ').any(|w| w == tag) && l.contains("crl=stale")
    });
    Ok(LoginOk { user: user.to_string(), crl_stale })
}

/// The machine side of a terminal login.
pub trait TerminalHost {
    /// Write `#c/hostowner`.
    fn write_hostowner(&mut self, user: &str) -> Result<(), String>;
}

/// Explicit local v2 login. Commit the prepared key only if the host accepts the name.
pub fn terminal_login_v2<'a>(
    vault: &'a mut v2::LoginVault,
    host: &mut impl TerminalHost,
    request: v2::Unlock<'_>,
) -> Result<&'a v2::Identity, v2::Error> {
    vault.unlock_with(request, |name| host.write_hostowner(name))
}

/// Terminal login (owner Q3): unlock into the boot factotum, then make the
/// user the hostowner.  The hostowner is written only after every check.
pub fn terminal_login(
    io: &mut impl FactotumIo,
    host: &mut impl TerminalHost,
    user: &str,
    passphrase: &str,
) -> Result<LoginOk, LoginError> {
    let ok = unlock(io, user, passphrase)?;
    host.write_hostowner(user).map_err(|e| LoginError::Other(format!("#c/hostowner: {e}")))?;
    Ok(ok)
}

fn server_identity(listing: &str) -> Result<(String, MeshCert), String> {
    for line in listing.lines() {
        let Some(rest) = line.strip_prefix("key ") else { continue };
        let attr = AttrList::parse(rest);
        if attr.find_val("proto") != Some("mesh_id") || attr.find_val("role") != Some("server") {
            continue;
        }
        let (Some(dom), Some(cert)) = (attr.find_val("dom"), attr.find_val("cert")) else {
            continue;
        };
        if let Some(cert) = unhex(cert).and_then(|b| MeshCert::from_bytes(&b).ok()) {
            return Ok((dom.to_string(), cert));
        }
    }
    Err("the console's factotum has no certified mesh_id role=server".to_string())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn expect_write(reply: Vec<u8>, what: &str) -> Result<Vec<u8>, String> {
    match reply.strip_prefix(b"ok write ") {
        Some(msg) => Ok(msg.to_vec()),
        None => Err(format!("{what}: {}", String::from_utf8_lossy(&reply))),
    }
}

fn expect_ok(reply: Vec<u8>, what: &str) -> Result<(), String> {
    if reply == b"ok" {
        Ok(())
    } else {
        Err(format!("{what}: {}", String::from_utf8_lossy(&reply)))
    }
}

/// A CPU console login's result: the capability to write to `#¤/capuse`.
#[derive(Debug, Eq, PartialEq)]
pub struct ConsoleLogin {
    /// The unlock result.
    pub ok: LoginOk,
    /// `hostowner@user@key`, registered by the hostowner factotum.
    pub cap: String,
}

/// CPU console login (owner Q3; Harvey `login.c` shape): `user_io` is a
/// fresh per-user factotum that already holds the public login keys,
/// `host_io` the hostowner's factotum.
pub fn console_login(
    user_io: &mut impl FactotumIo,
    host_io: &mut impl FactotumIo,
    user: &str,
    passphrase: &str,
) -> Result<ConsoleLogin, LoginError> {
    let ok = unlock(user_io, user, passphrase)?;
    let other = LoginError::Other;
    let (dom, server) = server_identity(&host_io.ctl_read().map_err(other)?).map_err(other)?;
    let node = hex(&server.node_id);
    user_io
        .ctl_write(&format!(
            "key proto=mesh_peer dom={} node={node} rs={}",
            quote(&dom),
            hex(&server.static_x25519_pub)
        ))
        .map_err(other)?;

    let c = user_io.rpc_open().map_err(other)?;
    // `login=console`: this loopback is a local login, which a stale CRL
    // does not refuse (owner Q5); every other dial and serve it does.
    let start =
        format!("start proto=noise_ik role=client dom={} node={node} login=console", quote(&dom));
    expect_ok(user_io.rpc(c, start.as_bytes()).map_err(other)?, "client start").map_err(other)?;
    let msg1 =
        expect_write(user_io.rpc(c, b"read").map_err(other)?, "client msg1").map_err(other)?;

    let s = host_io.rpc_open().map_err(other)?;
    let start =
        format!("start proto=noise_ik role=server dom={} need=user login=console", quote(&dom));
    expect_ok(host_io.rpc(s, start.as_bytes()).map_err(other)?, "server start").map_err(other)?;
    let mut write1 = b"write ".to_vec();
    write1.extend_from_slice(&msg1);
    let reply = host_io.rpc(s, &write1).map_err(other)?;
    if reply != b"ok" {
        return Err(classify(user, &String::from_utf8_lossy(&reply)));
    }
    let msg2 =
        expect_write(host_io.rpc(s, b"read").map_err(other)?, "server msg2").map_err(other)?;
    let mut write2 = b"write ".to_vec();
    write2.extend_from_slice(&msg2);
    expect_ok(user_io.rpc(c, &write2).map_err(other)?, "client msg2").map_err(other)?;
    let _ = user_io.rpc(c, b"read");
    let _ = host_io.rpc(s, b"read");

    let raw = host_io.rpc(s, b"authinfo").map_err(other)?;
    let body = raw
        .strip_prefix(b"ok ")
        .ok_or_else(|| LoginError::Other(format!("authinfo: {}", String::from_utf8_lossy(&raw))))?;
    let (ai, _) = AuthInfo::decode(body).ok_or(LoginError::Other("authinfo: malformed".into()))?;
    if ai.cuid != user.as_bytes() {
        return Err(LoginError::Other("authinfo names another user".to_string()));
    }
    if ai.cap.is_empty() {
        return Err(LoginError::Other("factotum could not register a capability".to_string()));
    }
    let cap =
        String::from_utf8(ai.cap.clone()).map_err(|_| other("capability not UTF-8".into()))?;
    Ok(ConsoleLogin { ok, cap })
}

/// [`FactotumIo`] over a mounted factotum's files (`<mtpt>/factotum/…`).
pub struct FileFactotum {
    dir: String,
    convs: Vec<File>,
}

impl FileFactotum {
    /// The factotum mounted at `mtpt` (usually `/mnt`).
    pub fn new(mtpt: &str) -> FileFactotum {
        FileFactotum { dir: format!("{mtpt}/factotum"), convs: Vec::new() }
    }
}

impl FactotumIo for FileFactotum {
    fn ctl_write(&mut self, line: &str) -> Result<(), String> {
        let path = format!("{}/ctl", self.dir);
        let mut f =
            OpenOptions::new().write(true).open(&path).map_err(|e| format!("{path}: {e}"))?;
        f.write_all(line.as_bytes()).map_err(|e| e.to_string())
    }

    fn ctl_read(&mut self) -> Result<String, String> {
        let path = format!("{}/ctl", self.dir);
        let mut text = String::new();
        File::open(&path)
            .and_then(|mut f| f.read_to_string(&mut text))
            .map_err(|e| format!("{path}: {e}"))?;
        Ok(text)
    }

    fn rpc_open(&mut self) -> Result<usize, String> {
        let path = format!("{}/rpc", self.dir);
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| format!("{path}: {e}"))?;
        self.convs.push(f);
        Ok(self.convs.len() - 1)
    }

    fn rpc(&mut self, conv: usize, request: &[u8]) -> Result<Vec<u8>, String> {
        let f = self.convs.get_mut(conv).ok_or("no such rpc conversation")?;
        f.write_all(request).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; crate::rpc::MAX_RPC];
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        buf.truncate(n);
        Ok(buf)
    }
}

#[cfg(test)]
mod tests;
