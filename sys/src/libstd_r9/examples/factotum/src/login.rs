//! Mesh-native login, the client half (LOGIN-MESH-DESIGN §5, step 5).
//!
//! A login never holds a private key. It sends factotum the canonical
//! protected profile path and passphrase (`ctl unlock vault= user= !passphrase=`);
//! factotum verifies the digest companion `R9CRED\0\0` credential, pinned
//! `mesh_ca` root, fresh `R9CRL\0\0\0` list, exact `R9US` directory name, and
//! writes nothing unless every check passes.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};

use r9_cmdlib::quote;

use crate::attr::AttrList;
use crate::keyring::zeroize_string;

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

/// Retained for callers that display a stale-CRL notice; canonical login and
/// mesh admission now fail closed on a missing or stale CRL.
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
    /// The vault's credential is a node credential.
    NotUser(String),
    /// The credential is revoked.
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
    /// Canonical login is fail-closed on a stale CRL; retained for callers.
    pub crl_stale: bool,
}

fn classify(user: &str, err: &str) -> LoginError {
    if err.contains("has no directory entry") || err.contains("is another name in the directory") {
        LoginError::NotInDirectory(user.to_string())
    } else if err.contains("not a user certificate") || err.contains("refuses a node certificate") {
        LoginError::NotUser(user.to_string())
    } else if err.contains("Revoked") {
        LoginError::Revoked(user.to_string())
    } else if err.contains("wrong passphrase")
        || err.contains("vault format")
        || err.starts_with(&vault_path(user))
    {
        LoginError::Incorrect
    } else {
        LoginError::Other(err.to_string())
    }
}

fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 27
        && bytes[0].is_ascii_alphabetic()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && name != "none"
}

/// Load the public login keys: comments and blank lines are skipped, a line
/// carrying a `!` field is refused, and only canonical `mesh_ca` (explicit
/// `issuer=`), `mesh_users path=`, and `mesh_crl path=` lines are accepted.
pub fn load_public_keys(io: &mut impl FactotumIo, text: &str) -> Result<usize, String> {
    let lines: Vec<&str> =
        text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    for line in &lines {
        if !line.starts_with("key ") {
            return Err(format!("{LOGIN_KEYS}: only public key lines: {line}"));
        }
        let attr = AttrList::parse(&line[4..]);
        if attr.iter().any(|a| a.name.starts_with('!')) {
            return Err(format!("{LOGIN_KEYS}: only public key lines: {line}"));
        }
        let proto = attr.find_val("proto").ok_or_else(|| format!("{LOGIN_KEYS}: missing proto"))?;
        let kind = crate::proto::ProtoKind::from_name(proto)
            .ok_or_else(|| format!("{LOGIN_KEYS}: unknown proto {proto}"))?;
        if !matches!(
            kind,
            crate::proto::ProtoKind::MeshCa
                | crate::proto::ProtoKind::MeshUsers
                | crate::proto::ProtoKind::MeshCrl
        ) {
            return Err(format!("{LOGIN_KEYS}: not a public login key: {line}"));
        }
        crate::meshkey::validate_key_line(kind, &attr, &AttrList::new())
            .map_err(|e| format!("{LOGIN_KEYS}: {e}"))?;
    }
    for line in &lines {
        io.ctl_write(line)?;
    }
    Ok(lines.len())
}


/// Unlock `user`'s canonical protected profile into `io` under the login checks.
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

/// Terminal login (owner Q3): unlock into the boot factotum, then make the
/// user the hostowner. The hostowner is written only after every check.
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

/// A CPU console login's result: the capability to write to `#¤/capuse`.
#[derive(Debug, Eq, PartialEq)]
pub struct ConsoleLogin {
    /// The unlock result.
    pub ok: LoginOk,
    /// `hostowner@user@key`, registered by the hostowner factotum.
    pub cap: String,
}

/// CPU console login requires canonical protected profiles on both sides;
/// the old mesh-keyring fixed-Noise loopback is removed.
pub fn console_login(
    _user_io: &mut impl FactotumIo,
    _host_io: &mut impl FactotumIo,
    _user: &str,
    _passphrase: &str,
) -> Result<ConsoleLogin, LoginError> {
    Err(LoginError::Other(
        "console login requires canonical protected profiles".to_string(),
    ))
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
