//! Restrictive local storage for enrolled desktop identities.
//!
//! Profiles live under the platform config directory, overridable with
//! `R9TERM_CONFIG_DIR`.  Directories are `0700`; every profile file is
//! `0600` and written atomically.  The client's X25519 static secret lives
//! only in its `client.key` file; debug output and errors redact secrets.
//! Canonical `R9CRED\0\0` credentials are stored in digest-named companion
//! files next to the enrollment text.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

use crypto::identity::MAX_CREDENTIAL_LEN;
use crypto::mac::blake3_hash;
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

    /// Save verified canonical enrollment material, preserving the existing client key.
    pub fn save_enrolled(&self, name: &str, login: &EnrolledLogin) -> Result<(), ProfileError> {
        validate_profile_name(name)?;
        login.verify().map_err(|error| {
            ProfileError::new(format!("invalid enrollment: {}", error.message()))
        })?;
        let dir = self.ensure_profile_dir(name)?;
        let key_path = dir.join(CLIENT_KEY_FILE);
        let key_exists = key_path.exists();
        if key_exists {
            let existing = read_client_key(&key_path)?;
            if *existing != *login.client_static_secret {
                return Err(ProfileError::new("existing client key does not match the enrollment"));
            }
        }

        let user_digest = write_companion(&dir, &login.user_cred)?;
        let gateway_digest = write_companion(&dir, &login.gateway_cred)?;
        if !key_exists {
            write_atomic(&key_path, &login.client_static_secret[..])?;
        }

        let mut text = Zeroizing::new(String::new());
        push_line(&mut text, "domain", &login.domain);
        push_line(&mut text, "user", &login.uname);
        push_line(&mut text, "endpoint", &login.endpoint);
        push_line(&mut text, "root_kid", &login.root_kid.to_string());
        push_hex(&mut text, "root_issuer", &login.root_issuer);
        push_hex(&mut text, "root_ed25519_pub", &login.root_ed25519_pub);
        push_line(&mut text, "observed_epoch", &login.observed_epoch.to_string());
        push_hex(&mut text, "user_cred", &user_digest);
        push_hex(&mut text, "gateway_cred", &gateway_digest);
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
        let login = parse_profile(&raw, &dir, static_secret)?;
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

fn read_private_bytes(path: &Path, max_len: usize) -> Result<Vec<u8>, ProfileError> {
    inspect_private_file(path, max_len)?;
    let file = File::open(path).map_err(|_| ProfileError::new("profile file is unreadable"))?;
    let mut raw = Vec::new();
    file.take((max_len + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|_| ProfileError::new("profile read failed"))?;
    if raw.len() > max_len {
        return Err(ProfileError::new("profile file is too large"));
    }
    Ok(raw)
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

fn write_companion(dir: &Path, bytes: &[u8]) -> Result<[u8; 32], ProfileError> {
    let digest = blake3_hash(bytes);
    let path = dir.join(hex_encode(&digest));
    if path.exists() {
        let existing = read_private_bytes(&path, MAX_CREDENTIAL_LEN)?;
        if existing != bytes {
            return Err(ProfileError::new("credential companion digest conflict"));
        }
    } else {
        write_atomic(&path, bytes)?;
    }
    Ok(digest)
}

fn read_companion(dir: &Path, digest: [u8; 32]) -> Result<Vec<u8>, ProfileError> {
    let name = hex_encode(&digest);
    let path = dir.join(&name);
    if !path.exists() {
        return Err(ProfileError::new("missing credential companion"));
    }
    let bytes = read_private_bytes(&path, MAX_CREDENTIAL_LEN)?;
    if blake3_hash(&bytes) != digest {
        return Err(ProfileError::new("credential companion digest mismatch"));
    }
    Ok(bytes)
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
    out.push_str(&hex_encode(bytes));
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
    if value.len() != N * 2
        || !value.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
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
    let bytes = decode_hex_array::<32>(value, what)?;
    Ok(Zeroizing::new(bytes))
}

fn set_once<T>(slot: &mut Option<T>, value: T, what: &str) -> Result<(), ProfileError> {
    if slot.replace(value).is_some() {
        return Err(ProfileError::new(format!("duplicate {what}")));
    }
    Ok(())
}

fn parse_nonzero_u16(value: &str, what: &str) -> Result<u16, ProfileError> {
    let parsed =
        value.parse::<u16>().map_err(|_| ProfileError::new(format!("invalid {what}")))?;
    if parsed == 0 {
        return Err(ProfileError::new(format!("invalid {what}")));
    }
    Ok(parsed)
}

fn missing(what: &str) -> ProfileError {
    ProfileError::new(format!("missing profile field: {what}"))
}

fn parse_profile(
    raw: &[u8],
    dir: &Path,
    static_secret: Zeroizing<[u8; 32]>,
) -> Result<EnrolledLogin, ProfileError> {
    let text = std::str::from_utf8(raw).map_err(|_| ProfileError::new("profile is not UTF-8"))?;
    let mut domain = None;
    let mut uname = None;
    let mut endpoint = None;
    let mut root_kid = None;
    let mut root_issuer = None;
    let mut root_pub = None;
    let mut observed_epoch = None;
    let mut user_cred = None;
    let mut gateway_cred = None;
    let mut psk = None;
    let mut server_pub = None;
    for line in text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            return Err(ProfileError::new("empty profile line"));
        }
        let (key, value) =
            line.split_once('=').ok_or_else(|| ProfileError::new("malformed profile line"))?;
        match key {
            "domain" => set_once(&mut domain, value.to_string(), "domain")?,
            "user" => set_once(&mut uname, value.to_string(), "user")?,
            "endpoint" => set_once(&mut endpoint, value.to_string(), "endpoint")?,
            "root_kid" => {
                let parsed = parse_nonzero_u16(value, "root_kid")?;
                set_once(&mut root_kid, parsed, "root_kid")?;
            }
            "root_issuer" => {
                let parsed = decode_hex_array::<16>(value, "root_issuer")?;
                set_once(&mut root_issuer, parsed, "root_issuer")?;
            }
            "root_ed25519_pub" => {
                let parsed = decode_hex_array::<32>(value, "root_ed25519_pub")?;
                set_once(&mut root_pub, parsed, "root_ed25519_pub")?;
            }
            "observed_epoch" => {
                let parsed = parse_nonzero_u16(value, "observed_epoch")?;
                set_once(&mut observed_epoch, parsed, "observed_epoch")?;
            }
            "user_cred" => {
                let parsed = decode_hex_array::<32>(value, "user_cred")?;
                set_once(&mut user_cred, parsed, "user_cred")?;
            }
            "gateway_cred" => {
                let parsed = decode_hex_array::<32>(value, "gateway_cred")?;
                set_once(&mut gateway_cred, parsed, "gateway_cred")?;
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
    let domain = domain.ok_or_else(|| missing("domain"))?;
    let uname = uname.ok_or_else(|| missing("user"))?;
    let endpoint = endpoint.ok_or_else(|| missing("endpoint"))?;
    let root_kid = root_kid.ok_or_else(|| missing("root_kid"))?;
    let root_issuer = root_issuer.ok_or_else(|| missing("root_issuer"))?;
    let root_ed25519_pub = root_pub.ok_or_else(|| missing("root_ed25519_pub"))?;
    let observed_epoch = observed_epoch.ok_or_else(|| missing("observed_epoch"))?;
    let user_digest = user_cred.ok_or_else(|| missing("user_cred"))?;
    let gateway_digest = gateway_cred.ok_or_else(|| missing("gateway_cred"))?;
    let psk = psk.ok_or_else(|| missing("psk"))?;
    let server_pub = server_pub.ok_or_else(|| missing("server_pub"))?;
    let user_cred = read_companion(dir, user_digest)?;
    let gateway_cred = read_companion(dir, gateway_digest)?;
    Ok(EnrolledLogin {
        client_static_secret: static_secret,
        user_cred,
        gateway_cred,
        psk,
        server_pub,
        domain,
        uname,
        endpoint,
        root_kid,
        root_issuer,
        root_ed25519_pub,
        observed_epoch,
    })
}
