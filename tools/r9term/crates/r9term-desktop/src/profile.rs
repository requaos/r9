//! Restrictive local storage for enrolled desktop identities.
//!
//! Profiles live under the platform config directory, overridable with
//! `R9TERM_CONFIG_DIR`.  Directories are `0700`; every profile file is
//! `0600` and written atomically.  The client's X25519 static secret lives
//! only in its `client.key` file; debug output and errors redact secrets.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

use crypto::cert::MeshCert;
use crypto::noise_ik::{Dh25519, X25519};
use zeroize::Zeroizing;

use crate::session::EnrolledLogin;

/// Environment override for tests and portable profiles.
pub const CONFIG_DIR_ENV: &str = "R9TERM_CONFIG_DIR";
/// The app directory name under the platform config root.
pub const APP_DIR: &str = "r9term-desktop";
/// The subdirectory holding named profiles.
pub const PROFILES_DIR: &str = "profiles";
/// The enrollment material file inside a profile.
pub const ENROLLMENT_FILE: &str = "enrollment";
/// The local X25519 static secret file inside a profile.
pub const CLIENT_KEY_FILE: &str = "client.key";

const PROFILE_VERSION: &str = "1";
const MAX_PROFILE_BYTES: usize = 16 * 1024;

/// A refused profile operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileError {
    message: String,
}

impl ProfileError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }

    /// The human-readable reason.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProfileError {}

/// A loaded enrolled profile.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnrolledProfile {
    pub name: String,
    pub login: EnrolledLogin,
}

/// A locally generated client identity and its public key.
pub struct ClientIdentity {
    pub public_key: [u8; 32],
    pub static_secret: Zeroizing<[u8; 32]>,
}

impl fmt::Debug for ClientIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientIdentity")
            .field("public_key", &hex_encode(&self.public_key))
            .field("static_secret", &"<redacted>")
            .finish()
    }
}

/// Storage rooted at one config directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileStore {
    root: PathBuf,
}

impl ProfileStore {
    /// Use an explicit config root (tests, callers with their own temp dir).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Resolve the platform config directory or `R9TERM_CONFIG_DIR`.
    pub fn from_env() -> Result<Self, ProfileError> {
        Ok(Self::new(default_config_root()?))
    }

    /// The config root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The profile directory path without creating it.
    pub fn profile_dir(&self, name: &str) -> Result<PathBuf, ProfileError> {
        validate_profile_name(name)?;
        Ok(self.root.join(PROFILES_DIR).join(name))
    }

    fn ensure_profile_dir(&self, name: &str) -> Result<PathBuf, ProfileError> {
        validate_profile_name(name)?;
        ensure_private_dir(&self.root)?;
        let profiles = self.root.join(PROFILES_DIR);
        ensure_private_dir(&profiles)?;
        let dir = profiles.join(name);
        ensure_private_dir(&dir)?;
        Ok(dir)
    }

    /// Load an existing client key, or generate and store a fresh one.
    pub fn prepare_identity(&self, name: &str) -> Result<ClientIdentity, ProfileError> {
        validate_profile_name(name)?;
        let dir = self.ensure_profile_dir(name)?;
        let key_path = dir.join(CLIENT_KEY_FILE);
        if key_path.exists() {
            let static_secret = read_client_key(&key_path)?;
            let public_key = X25519.pubkey_from_secret(&static_secret);
            return Ok(ClientIdentity { public_key, static_secret });
        }
        let mut static_secret = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *static_secret)
            .map_err(|_| ProfileError::new("platform RNG failed"))?;
        let public_key = X25519.pubkey_from_secret(&static_secret);
        write_atomic(&key_path, &static_secret[..])?;
        Ok(ClientIdentity { public_key, static_secret })
    }

    /// Save verified enrollment material, preserving the existing client key.
    pub fn save_enrolled(&self, name: &str, login: &EnrolledLogin) -> Result<(), ProfileError> {
        validate_profile_name(name)?;
        login.verify().map_err(|error| {
            ProfileError::new(format!("invalid enrollment: {}", error.message()))
        })?;
        let dir = self.ensure_profile_dir(name)?;
        let key_path = dir.join(CLIENT_KEY_FILE);
        if key_path.exists() {
            let existing = read_client_key(&key_path)?;
            if *existing != *login.client_static_secret {
                return Err(ProfileError::new("existing client key does not match the enrollment"));
            }
        } else {
            write_atomic(&key_path, &login.client_static_secret[..])?;
        }

        let mut text = Zeroizing::new(String::new());
        push_line(&mut text, "version", PROFILE_VERSION);
        push_line(&mut text, "domain", &login.domain);
        push_line(&mut text, "user", &login.uname);
        push_line(&mut text, "endpoint", &login.endpoint);
        push_line(&mut text, "ca_kid", &login.ca_kid.to_string());
        push_hex(&mut text, "ca_ed25519_pub", &login.ca_ed25519_pub);
        push_line(&mut text, "observed_epoch", &login.observed_epoch.to_string());
        push_hex(&mut text, "client_cert", &login.client_cert.to_bytes());
        push_hex(&mut text, "edge_cert", &login.edge_cert.to_bytes());
        push_hex(&mut text, "psk", &login.psk[..]);
        push_hex(&mut text, "server_pub", &login.server_pub);
        write_atomic(&dir.join(ENROLLMENT_FILE), text.as_bytes())?;
        Ok(())
    }

    /// Load and validate a saved profile without rotating any key material.
    pub fn load_enrolled(&self, name: &str) -> Result<EnrolledProfile, ProfileError> {
        validate_profile_name(name)?;
        let dir = self.profile_dir(name)?;
        if !dir.is_dir() {
            return Err(ProfileError::new("profile not found"));
        }
        let key_path = dir.join(CLIENT_KEY_FILE);
        if !key_path.exists() {
            return Err(ProfileError::new("profile has no client key"));
        }
        let static_secret = read_client_key(&key_path)?;
        let raw = read_profile_file(&dir.join(ENROLLMENT_FILE))?;
        let login = parse_profile(&raw, static_secret)?;
        login
            .verify()
            .map_err(|error| ProfileError::new(format!("invalid profile: {}", error.message())))?;
        Ok(EnrolledProfile { name: name.to_string(), login })
    }
}

/// Validate a profile name usable as one path component.
pub fn validate_profile_name(name: &str) -> Result<(), ProfileError> {
    if name.is_empty()
        || name.len() > 64
        || name == "."
        || name == ".."
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(ProfileError::new("invalid profile name"));
    }
    Ok(())
}

fn default_config_root() -> Result<PathBuf, ProfileError> {
    if let Some(value) = std::env::var_os(CONFIG_DIR_ENV) {
        if value.is_empty() {
            return Err(ProfileError::new("R9TERM_CONFIG_DIR must not be empty"));
        }
        return Ok(PathBuf::from(value));
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| ProfileError::new("HOME is not set"))?;
        Ok(home.join("Library/Application Support").join(APP_DIR))
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Ok(PathBuf::from(xdg).join(APP_DIR));
        }
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ProfileError::new("HOME is not set"))?;
        Ok(PathBuf::from(home).join(".config").join(APP_DIR))
    }
}

fn ensure_private_dir(path: &Path) -> Result<(), ProfileError> {
    if !path.exists() {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder
            .create(path)
            .map_err(|error| ProfileError::new(format!("create profile directory: {error}")))?;
    }
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|error| ProfileError::new(format!("secure profile directory: {error}")))?;
    Ok(())
}

fn inspect_private_file(path: &Path, max_len: usize) -> Result<(), ProfileError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| ProfileError::new(format!("profile file: {error}")))?;
    if !metadata.file_type().is_file() {
        return Err(ProfileError::new("profile entry is not a regular file"));
    }
    if metadata.len() > max_len as u64 {
        return Err(ProfileError::new("profile file is too large"));
    }
    #[cfg(unix)]
    if metadata.permissions().mode() & 0o777 != 0o600 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|error| ProfileError::new(format!("secure profile file: {error}")))?;
    }
    Ok(())
}

fn read_client_key(path: &Path) -> Result<Zeroizing<[u8; 32]>, ProfileError> {
    inspect_private_file(path, 32)?;
    let mut file =
        File::open(path).map_err(|_| ProfileError::new("profile client key is unreadable"))?;
    let mut key = Zeroizing::new([0u8; 32]);
    file.read_exact(&mut key[..]).map_err(|_| ProfileError::new("malformed client key"))?;
    let mut extra = [0u8; 1];
    if file.read(&mut extra).map_err(|_| ProfileError::new("client key read failed"))? != 0 {
        return Err(ProfileError::new("malformed client key"));
    }
    Ok(key)
}

fn read_profile_file(path: &Path) -> Result<Zeroizing<Vec<u8>>, ProfileError> {
    inspect_private_file(path, MAX_PROFILE_BYTES)?;
    let file = File::open(path).map_err(|_| ProfileError::new("profile is unreadable"))?;
    let mut raw = Zeroizing::new(Vec::new());
    file.take((MAX_PROFILE_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|_| ProfileError::new("profile read failed"))?;
    if raw.len() > MAX_PROFILE_BYTES {
        return Err(ProfileError::new("profile file is too large"));
    }
    Ok(raw)
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<(), ProfileError> {
    let parent = path.parent().ok_or_else(|| ProfileError::new("profile path has no directory"))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| ProfileError::new("invalid profile file name"))?;
    for attempt in 0..32u32 {
        let temp = parent.join(format!(".{file_name}.{}.{}.tmp", std::process::id(), attempt));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = match options.open(&temp) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(ProfileError::new(format!("create profile file: {error}"))),
        };
        let write_result = (|| -> io::Result<()> {
            #[cfg(unix)]
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
            file.write_all(data)?;
            file.sync_all()
        })();
        drop(file);
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp);
            return Err(ProfileError::new(format!("write profile file: {error}")));
        }
        if let Err(error) = fs::rename(&temp, path) {
            let _ = fs::remove_file(&temp);
            return Err(ProfileError::new(format!("write profile file: {error}")));
        }
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
        return Ok(());
    }
    Err(ProfileError::new("could not create a temporary profile file"))
}

fn push_line(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push('=');
    out.push_str(value);
    out.push('\n');
}

fn push_hex(out: &mut String, key: &str, bytes: &[u8]) {
    out.push_str(key);
    out.push('=');
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out.push('\n');
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex_array<const N: usize>(value: &str, what: &str) -> Result<[u8; N], ProfileError> {
    if value.len() != N * 2 {
        return Err(ProfileError::new(format!("invalid {what}")));
    }
    let mut out = [0u8; N];
    for (index, slot) in out.iter_mut().enumerate() {
        let pair = value
            .get(index * 2..index * 2 + 2)
            .ok_or_else(|| ProfileError::new(format!("invalid {what}")))?;
        *slot = u8::from_str_radix(pair, 16)
            .map_err(|_| ProfileError::new(format!("invalid {what}")))?;
    }
    Ok(out)
}

fn decode_hex_secret(value: &str, what: &str) -> Result<Zeroizing<[u8; 32]>, ProfileError> {
    let mut out = Zeroizing::new([0u8; 32]);
    if value.len() != 64 {
        return Err(ProfileError::new(format!("invalid {what}")));
    }
    for (index, slot) in out.iter_mut().enumerate() {
        let pair = value
            .get(index * 2..index * 2 + 2)
            .ok_or_else(|| ProfileError::new(format!("invalid {what}")))?;
        *slot = u8::from_str_radix(pair, 16)
            .map_err(|_| ProfileError::new(format!("invalid {what}")))?;
    }
    Ok(out)
}

fn set_once<T>(slot: &mut Option<T>, value: T, what: &str) -> Result<(), ProfileError> {
    if slot.replace(value).is_some() {
        return Err(ProfileError::new(format!("duplicate {what}")));
    }
    Ok(())
}

fn parse_profile(
    raw: &[u8],
    static_secret: Zeroizing<[u8; 32]>,
) -> Result<EnrolledLogin, ProfileError> {
    let text = std::str::from_utf8(raw).map_err(|_| ProfileError::new("profile is not UTF-8"))?;
    let mut version = None;
    let mut domain = None;
    let mut uname = None;
    let mut endpoint = None;
    let mut ca_kid = None;
    let mut ca_pub = None;
    let mut observed_epoch = None;
    let mut client_cert = None;
    let mut edge_cert = None;
    let mut psk = None;
    let mut server_pub = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let (key, value) =
            line.split_once('=').ok_or_else(|| ProfileError::new("malformed profile line"))?;
        match key {
            "version" => set_once(&mut version, value.to_string(), "version")?,
            "domain" => set_once(&mut domain, value.to_string(), "domain")?,
            "user" => set_once(&mut uname, value.to_string(), "user")?,
            "endpoint" => set_once(&mut endpoint, value.to_string(), "endpoint")?,
            "ca_kid" => {
                let parsed =
                    value.parse::<u16>().map_err(|_| ProfileError::new("invalid ca_kid"))?;
                set_once(&mut ca_kid, parsed, "ca_kid")?;
            }
            "ca_ed25519_pub" => {
                let parsed = decode_hex_array::<32>(value, "ca_ed25519_pub")?;
                set_once(&mut ca_pub, parsed, "ca_ed25519_pub")?;
            }
            "observed_epoch" => {
                let parsed = value
                    .parse::<u16>()
                    .map_err(|_| ProfileError::new("invalid observed_epoch"))?;
                set_once(&mut observed_epoch, parsed, "observed_epoch")?;
            }
            "client_cert" => {
                let bytes = decode_hex_array::<152>(value, "client_cert")?;
                let cert = MeshCert::from_bytes(&bytes)
                    .map_err(|_| ProfileError::new("invalid client_cert"))?;
                set_once(&mut client_cert, cert, "client_cert")?;
            }
            "edge_cert" => {
                let bytes = decode_hex_array::<152>(value, "edge_cert")?;
                let cert = MeshCert::from_bytes(&bytes)
                    .map_err(|_| ProfileError::new("invalid edge_cert"))?;
                set_once(&mut edge_cert, cert, "edge_cert")?;
            }
            "psk" => {
                let parsed = decode_hex_secret(value, "psk")?;
                set_once(&mut psk, parsed, "psk")?;
            }
            "server_pub" => {
                let parsed = decode_hex_array::<32>(value, "server_pub")?;
                set_once(&mut server_pub, parsed, "server_pub")?;
            }
            _ => return Err(ProfileError::new("unknown profile field")),
        }
    }
    if version.as_deref() != Some(PROFILE_VERSION) {
        return Err(ProfileError::new("unsupported profile version"));
    }
    Ok(EnrolledLogin {
        client_static_secret: static_secret,
        client_cert: client_cert.ok_or_else(|| ProfileError::new("missing profile field"))?,
        edge_cert: edge_cert.ok_or_else(|| ProfileError::new("missing profile field"))?,
        psk: psk.ok_or_else(|| ProfileError::new("missing profile field"))?,
        server_pub: server_pub.ok_or_else(|| ProfileError::new("missing profile field"))?,
        domain: domain.ok_or_else(|| ProfileError::new("missing profile field"))?,
        uname: uname.ok_or_else(|| ProfileError::new("missing profile field"))?,
        endpoint: endpoint.ok_or_else(|| ProfileError::new("missing profile field"))?,
        ca_kid: ca_kid.ok_or_else(|| ProfileError::new("missing profile field"))?,
        ca_ed25519_pub: ca_pub.ok_or_else(|| ProfileError::new("missing profile field"))?,
        observed_epoch: observed_epoch.ok_or_else(|| ProfileError::new("missing profile field"))?,
    })
}
