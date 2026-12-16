//! `auth/secstore` and `auth/secstore/secstored`: an encrypted per-user
//! secret store.
//!
//! The client encrypts every file before it leaves the machine.  A vault is
//! ChaCha20 (RFC 8439) under an HKDF-SHA256 key derived from the
//! passphrase, authenticated with keyed BLAKE3 over the header and
//! ciphertext (encrypt-then-MAC), and every key and plaintext is held in a
//! [`Zeroizing`] buffer.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crypto::kdf::{hkdf_expand, hkdf_extract};
use crypto::mac::{blake3_hash, blake3_keyed, verify_keyed};
use crypto::page::chacha20_xor;
use zeroize::Zeroizing;

/// The vault magic.
pub const MAGIC: &[u8; 12] = b"R9SECSTORE1\n";
/// The current vault version.
pub const VERSION: u8 = 1;
/// Salt length.
pub const SALT_LEN: usize = 16;
/// Nonce length.
pub const NONCE_LEN: usize = 12;
/// Tag length.
pub const TAG_LEN: usize = 32;
/// The largest secret accepted.
pub const MAX_SECRET: usize = 1 << 20;

/// A secstore failure.
#[derive(Debug)]
pub enum Error {
    /// A file or socket failed.
    Io(io::Error),
    /// The bytes are not a vault.
    Format(String),
    /// The passphrase did not authenticate the vault.
    Tamper,
    /// The server refused the request.
    Server(String),
    /// The cryptographic primitive refused the request.
    Crypto(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "i/o: {error}"),
            Self::Format(text) => write!(f, "format: {text}"),
            Self::Tamper => f.write_str("vault authentication failed"),
            Self::Server(text) => write!(f, "server: {text}"),
            Self::Crypto(text) => write!(f, "crypto: {text}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A sealed vault.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vault {
    /// The per-vault salt.
    pub salt: [u8; SALT_LEN],
    /// The ChaCha20 nonce.
    pub nonce: [u8; NONCE_LEN],
    /// The ciphertext.
    pub ciphertext: Vec<u8>,
    /// The keyed-BLAKE3 tag.
    pub tag: [u8; TAG_LEN],
}

impl Vault {
    /// The wire bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            MAGIC.len() + 1 + SALT_LEN + NONCE_LEN + 4 + self.ciphertext.len() + TAG_LEN,
        );
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&self.nonce);
        out.extend_from_slice(&(self.ciphertext.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.ciphertext);
        out.extend_from_slice(&self.tag);
        out
    }

    /// Parse wire bytes, checking lengths but not the tag.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let header = MAGIC.len();
        if bytes.len() < header + 1 + SALT_LEN + NONCE_LEN + 4 + TAG_LEN {
            return Err(Error::Format(String::from("short vault")));
        }
        if &bytes[..header] != MAGIC {
            return Err(Error::Format(String::from("bad magic")));
        }
        if bytes[header] != VERSION {
            return Err(Error::Format(format!("unknown version {}", bytes[header])));
        }
        let mut at = header + 1;
        let mut salt = [0u8; SALT_LEN];
        salt.copy_from_slice(&bytes[at..at + SALT_LEN]);
        at += SALT_LEN;
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(&bytes[at..at + NONCE_LEN]);
        at += NONCE_LEN;
        let length =
            u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize;
        at += 4;
        if bytes.len() != at + length + TAG_LEN {
            return Err(Error::Format(String::from("ciphertext length mismatch")));
        }
        let ciphertext = bytes[at..at + length].to_vec();
        at += length;
        let mut tag = [0u8; TAG_LEN];
        tag.copy_from_slice(&bytes[at..at + TAG_LEN]);
        Ok(Self { salt, nonce, ciphertext, tag })
    }
}

fn keys(passphrase: &[u8], salt: &[u8; SALT_LEN]) -> (Zeroizing<[u8; 32]>, Zeroizing<[u8; 32]>) {
    let prk = Zeroizing::new(hkdf_extract(salt, passphrase));
    let mut encryption = Zeroizing::new([0u8; 32]);
    let mut authentication = Zeroizing::new([0u8; 32]);
    let _ = hkdf_expand(&prk, b"r9-secstore-v1:encryption", &mut encryption[..]);
    let _ = hkdf_expand(&prk, b"r9-secstore-v1:authentication", &mut authentication[..]);
    (encryption, authentication)
}

fn aad(
    salt: &[u8; SALT_LEN],
    nonce: &[u8; NONCE_LEN],
    length: usize,
    ciphertext: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(MAGIC.len() + 1 + SALT_LEN + NONCE_LEN + 4 + ciphertext.len());
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(salt);
    out.extend_from_slice(nonce);
    out.extend_from_slice(&(length as u32).to_be_bytes());
    out.extend_from_slice(ciphertext);
    out
}

/// Seal a secret with a passphrase and caller-supplied salt and nonce.
pub fn seal(
    passphrase: &[u8],
    secret: &[u8],
    salt: [u8; SALT_LEN],
    nonce: [u8; NONCE_LEN],
) -> Result<Vault, Error> {
    if secret.len() > MAX_SECRET {
        return Err(Error::Format(String::from("secret too large")));
    }
    let (encryption, authentication) = keys(passphrase, &salt);
    let mut ciphertext = secret.to_vec();
    chacha20_xor(&encryption, &nonce, 0, &mut ciphertext)
        .map_err(|error| Error::Crypto(format!("{error:?}")))?;
    let tag = blake3_keyed(&authentication, &aad(&salt, &nonce, ciphertext.len(), &ciphertext));
    Ok(Vault { salt, nonce, ciphertext, tag })
}

/// Seal with salt and nonce derived from the clock and a process counter.
pub fn seal_random(passphrase: &[u8], secret: &[u8]) -> Result<Vault, Error> {
    let mut material = Vec::new();
    material.extend_from_slice(&crate::util::now_unix().to_be_bytes());
    material.extend_from_slice(&std::process::id().to_be_bytes());
    material.extend_from_slice(&next_nonce().to_be_bytes());
    let digest = blake3_hash(&material);
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&digest[..SALT_LEN]);
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&digest[SALT_LEN..SALT_LEN + NONCE_LEN]);
    seal(passphrase, secret, salt, nonce)
}

/// Open a vault, authenticating before decrypting.  The plaintext is
/// zeroed when dropped.
pub fn open(passphrase: &[u8], vault: &Vault) -> Result<Zeroizing<Vec<u8>>, Error> {
    let (encryption, authentication) = keys(passphrase, &vault.salt);
    let authenticated = aad(&vault.salt, &vault.nonce, vault.ciphertext.len(), &vault.ciphertext);
    if verify_keyed(&authentication, &authenticated, &vault.tag).is_err() {
        return Err(Error::Tamper);
    }
    let mut plaintext = Zeroizing::new(vault.ciphertext.clone());
    chacha20_xor(&encryption, &vault.nonce, 0, &mut plaintext[..])
        .map_err(|error| Error::Crypto(format!("{error:?}")))?;
    Ok(plaintext)
}

static NONCE: AtomicU64 = AtomicU64::new(0);

fn next_nonce() -> u64 {
    NONCE.fetch_add(1, Ordering::Relaxed)
}

/// A request from a secstore client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Store an opaque vault under a name.
    Put {
        /// The user.
        user: String,
        /// The file name.
        name: String,
        /// The sealed vault.
        vault: Vec<u8>,
    },
    /// Fetch a vault.
    Get {
        /// The user.
        user: String,
        /// The file name.
        name: String,
    },
    /// List the user's names.
    List {
        /// The user.
        user: String,
    },
    /// Remove a file.
    Remove {
        /// The user.
        user: String,
        /// The file name.
        name: String,
    },
}

impl Request {
    /// The account the request names.
    pub fn user(&self) -> &str {
        match self {
            Self::Put { user, .. } | Self::Get { user, .. } | Self::List { user } | Self::Remove { user, .. } => user,
        }
    }

    /// Encode the request.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let (op, user, name, body) = match self {
            Self::Put { user, name, vault } => (1u8, user, name, vault.as_slice()),
            Self::Get { user, name } => (2, user, name, &[][..]),
            Self::List { user } => (3, user, &String::new(), &[][..]),
            Self::Remove { user, name } => (4, user, name, &[][..]),
        };
        out.push(op);
        put_string(&mut out, user);
        put_string(&mut out, name);
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    /// Decode a request.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let mut at = 0;
        let op = *bytes.first().ok_or_else(|| Error::Format(String::from("empty request")))?;
        at += 1;
        let user = get_string(bytes, &mut at)?;
        let name = get_string(bytes, &mut at)?;
        if bytes.len() < at + 4 {
            return Err(Error::Format(String::from("short request")));
        }
        let length =
            u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize;
        at += 4;
        if bytes.len() != at + length {
            return Err(Error::Format(String::from("request length mismatch")));
        }
        let body = bytes[at..at + length].to_vec();
        match op {
            1 => Ok(Self::Put { user, name, vault: body }),
            2 => Ok(Self::Get { user, name }),
            3 => Ok(Self::List { user }),
            4 => Ok(Self::Remove { user, name }),
            _ => Err(Error::Format(format!("unknown request {op}"))),
        }
    }
}

fn put_string(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(&(text.len() as u16).to_be_bytes());
    out.extend_from_slice(text.as_bytes());
}

fn get_string(bytes: &[u8], at: &mut usize) -> Result<String, Error> {
    if bytes.len() < *at + 2 {
        return Err(Error::Format(String::from("short string")));
    }
    let length = u16::from_be_bytes([bytes[*at], bytes[*at + 1]]) as usize;
    *at += 2;
    if bytes.len() < *at + length {
        return Err(Error::Format(String::from("string length mismatch")));
    }
    let text = String::from_utf8(bytes[*at..*at + length].to_vec())
        .map_err(|_| Error::Format(String::from("string is not UTF-8")))?;
    *at += length;
    Ok(text)
}

/// A response from the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Response {
    /// The operation succeeded.
    Ok(Vec<u8>),
    /// The operation failed.
    Err(String),
}

impl Response {
    /// Encode.
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            Self::Ok(body) => {
                let mut out = vec![0u8];
                out.extend_from_slice(&(body.len() as u32).to_be_bytes());
                out.extend_from_slice(body);
                out
            }
            Self::Err(text) => {
                let mut out = vec![1u8];
                out.extend_from_slice(&(text.len() as u32).to_be_bytes());
                out.extend_from_slice(text.as_bytes());
                out
            }
        }
    }

    /// Decode.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < 5 {
            return Err(Error::Format(String::from("short response")));
        }
        let length = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]) as usize;
        if bytes.len() != 5 + length {
            return Err(Error::Format(String::from("response length mismatch")));
        }
        let body = bytes[5..].to_vec();
        match bytes[0] {
            0 => Ok(Self::Ok(body)),
            1 => Ok(Self::Err(String::from_utf8_lossy(&body).into_owned())),
            other => Err(Error::Format(format!("unknown response {other}"))),
        }
    }
}

/// The server's storage root.
#[derive(Clone, Debug)]
pub struct StoreServer {
    root: PathBuf,
}

impl StoreServer {
    /// A server at a directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Answer one request.
    pub fn handle(&self, request: &Request) -> Response {
        match self.try_handle(request) {
            Ok(body) => Response::Ok(body),
            Err(error) => Response::Err(error.to_string()),
        }
    }

    fn try_handle(&self, request: &Request) -> Result<Vec<u8>, Error> {
        match request {
            Request::Put { user, name, vault } => {
                if vault.len() > MAX_SECRET + 256 {
                    return Err(Error::Format(String::from("vault too large")));
                }
                let path = self.path(user, name)?;
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let temp = path.with_extension("tmp");
                fs::write(&temp, vault)?;
                fs::rename(&temp, &path)?;
                Ok(Vec::new())
            }
            Request::Get { user, name } => {
                let path = self.path(user, name)?;
                Ok(fs::read(path)?)
            }
            Request::List { user } => {
                let dir = self.root.join(safe_name(user)?);
                let mut names = Vec::new();
                if let Ok(entries) = fs::read_dir(&dir) {
                    for entry in entries.flatten() {
                        if let Some(name) = entry.file_name().to_str() {
                            names.push(name.to_owned());
                        }
                    }
                }
                names.sort();
                Ok(names.join("\n").into_bytes())
            }
            Request::Remove { user, name } => {
                let path = self.path(user, name)?;
                fs::remove_file(path)?;
                Ok(Vec::new())
            }
        }
    }

    fn path(&self, user: &str, name: &str) -> Result<PathBuf, Error> {
        Ok(self.root.join(safe_name(user)?).join(safe_name(name)?))
    }
}

fn safe_name(text: &str) -> Result<String, Error> {
    if text.is_empty()
        || text.len() > 128
        || text == "."
        || text == ".."
        || text.contains(['/', '\\', '\0'])
    {
        return Err(Error::Format(format!("bad name {text:?}")));
    }
    Ok(text.to_owned())
}

/// A request channel: TCP, a test buffer, or anything else.
pub trait Channel {
    /// Send a request and read its response.
    fn call(&mut self, request: &[u8]) -> io::Result<Vec<u8>>;
}

/// An in-process channel to a server, for tests and the local client.
pub struct LocalChannel<'a> {
    /// The server.
    pub server: &'a StoreServer,
    /// What was asked, in order.
    pub requests: Vec<Request>,
}

impl Channel for LocalChannel<'_> {
    fn call(&mut self, request: &[u8]) -> io::Result<Vec<u8>> {
        let request = Request::from_bytes(request)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        self.requests.push(request.clone());
        Ok(self.server.handle(&request).to_bytes())
    }
}

/// A frame channel over a read/write stream: one length-prefixed request
/// and response.
pub struct StreamChannel<S: Read + Write> {
    /// The stream.
    pub stream: S,
}

impl<S: Read + Write> Channel for StreamChannel<S> {
    fn call(&mut self, request: &[u8]) -> io::Result<Vec<u8>> {
        self.stream.write_all(&(request.len() as u32).to_be_bytes())?;
        self.stream.write_all(request)?;
        self.stream.flush()?;
        let mut length = [0u8; 4];
        self.stream.read_exact(&mut length)?;
        let length = u32::from_be_bytes(length) as usize;
        if length > MAX_SECRET + 1024 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "response too large"));
        }
        let mut response = vec![0u8; length];
        self.stream.read_exact(&mut response)?;
        Ok(response)
    }
}

/// Serve framed requests on a stream until it ends, for a connection
/// already authenticated as `authenticated`: a request naming any other
/// account is refused (Harvey secstored serves only the PAK-proven user).
pub fn serve_stream<S: Read + Write>(mut stream: S, server: &StoreServer, authenticated: &str) -> io::Result<()> {
    loop {
        let mut length = [0u8; 4];
        match stream.read_exact(&mut length) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(error),
        }
        let length = u32::from_be_bytes(length) as usize;
        if length > MAX_SECRET + 64 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "request too large"));
        }
        let mut request = vec![0u8; length];
        stream.read_exact(&mut request)?;
        let response = match Request::from_bytes(&request) {
            Ok(request) if authenticated.is_empty() || request.user() != authenticated => {
                Response::Err(format!("permission denied: {} is not {authenticated:?}", request.user())).to_bytes()
            }
            Ok(request) => server.handle(&request).to_bytes(),
            Err(error) => Response::Err(error.to_string()).to_bytes(),
        };
        stream.write_all(&(response.len() as u32).to_be_bytes())?;
        stream.write_all(&response)?;
        stream.flush()?;
    }
}

/// The client side: encrypts and decrypts around a transport.
pub struct SecStore<C: Channel> {
    channel: C,
    user: String,
}

impl<C: Channel> SecStore<C> {
    /// A client for a user over a channel.
    pub fn new(channel: C, user: impl Into<String>) -> Self {
        Self { channel, user: user.into() }
    }

    /// Store a secret under a name.
    pub fn put(&mut self, name: &str, passphrase: &[u8], secret: &[u8]) -> Result<(), Error> {
        let vault = seal_random(passphrase, secret)?;
        let request = Request::Put {
            user: self.user.clone(),
            name: name.to_owned(),
            vault: vault.to_bytes(),
        };
        self.exchange(&request)?;
        Ok(())
    }

    /// Fetch and decrypt a secret.
    pub fn get(&mut self, name: &str, passphrase: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        let request = Request::Get { user: self.user.clone(), name: name.to_owned() };
        let body = self.exchange(&request)?;
        let vault = Vault::from_bytes(&body)?;
        open(passphrase, &vault)
    }

    /// List the names.
    pub fn list(&mut self) -> Result<Vec<String>, Error> {
        let request = Request::List { user: self.user.clone() };
        let body = self.exchange(&request)?;
        Ok(String::from_utf8_lossy(&body)
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// Remove a name.
    pub fn remove(&mut self, name: &str) -> Result<(), Error> {
        let request = Request::Remove { user: self.user.clone(), name: name.to_owned() };
        self.exchange(&request)?;
        Ok(())
    }

    fn exchange(&mut self, request: &Request) -> Result<Vec<u8>, Error> {
        let response = self.channel.call(&request.to_bytes())?;
        match Response::from_bytes(&response)? {
            Response::Ok(body) => Ok(body),
            Response::Err(text) => Err(Error::Server(text)),
        }
    }
}

/// The users and names in a store (for diagnostics).
pub fn inventory(root: &Path) -> io::Result<BTreeMap<String, Vec<String>>> {
    let mut out = BTreeMap::new();
    for user in fs::read_dir(root)? {
        let user = user?;
        if !user.file_type()?.is_dir() {
            continue;
        }
        let name = user.file_name().to_string_lossy().into_owned();
        let mut files = Vec::new();
        for entry in fs::read_dir(user.path())? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && let Some(file) = entry.file_name().to_str()
            {
                files.push(file.to_owned());
            }
        }
        files.sort();
        out.insert(name, files);
    }
    Ok(out)
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::TempDir;

    #[test]
    fn seal_and_open_round_trip_with_zeroizing_plaintext() {
        let salt = [7u8; SALT_LEN];
        let nonce = [9u8; NONCE_LEN];
        let vault = seal(b"correct horse", b"secret material", salt, nonce).unwrap();
        assert_ne!(vault.ciphertext, b"secret material");
        let opened = open(b"correct horse", &vault).unwrap();
        assert_eq!(&opened[..], b"secret material");
        let bytes = vault.to_bytes();
        let parsed = Vault::from_bytes(&bytes).unwrap();
        assert_eq!(parsed, vault);
        assert_eq!(&open(b"correct horse", &parsed).unwrap()[..], b"secret material");
    }

    #[test]
    fn wrong_passphrase_and_tampering_are_refused() {
        let salt = [1u8; SALT_LEN];
        let nonce = [2u8; NONCE_LEN];
        let mut vault = seal(b"pass", b"top secret", salt, nonce).unwrap();
        assert!(matches!(open(b"wrong", &vault), Err(Error::Tamper)));
        vault.ciphertext[0] ^= 1;
        assert!(matches!(open(b"pass", &vault), Err(Error::Tamper)));
        let mut_bytes = seal(b"pass", b"top secret", salt, nonce).unwrap();
        let mut bytes = mut_bytes.to_bytes();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        let parsed = Vault::from_bytes(&bytes).unwrap();
        assert!(matches!(open(b"pass", &parsed), Err(Error::Tamper)));
    }

    #[test]
    fn malformed_vaults_are_errors_not_panics() {
        assert!(Vault::from_bytes(b"short").is_err());
        let mut vault = seal(b"p", b"x", [0u8; SALT_LEN], [0u8; NONCE_LEN]).unwrap();
        vault.ciphertext.push(0);
        let mut bytes = vault.to_bytes();
        let length_at = MAGIC.len() + 1 + SALT_LEN + NONCE_LEN;
        bytes[length_at..length_at + 4].copy_from_slice(&99u32.to_be_bytes());
        assert!(Vault::from_bytes(&bytes).is_err());
        for cut in 0..40 {
            let bytes = seal(b"p", b"x", [0u8; SALT_LEN], [0u8; NONCE_LEN]).unwrap().to_bytes();
            assert!(Vault::from_bytes(&bytes[..cut.min(bytes.len())]).is_err());
        }
    }

    #[test]
    fn client_and_server_round_trip_over_a_local_channel() {
        let dir = TempDir::new("secstore").unwrap();
        let server = StoreServer::new(dir.path());
        let mut client =
            SecStore::new(LocalChannel { server: &server, requests: Vec::new() }, "glenda");
        client.put("mail", b"passphrase", b"password=letmein\n").unwrap();
        assert_eq!(client.list().unwrap(), vec![String::from("mail")]);
        let secret = client.get("mail", b"passphrase").unwrap();
        assert_eq!(&secret[..], b"password=letmein\n");
        assert!(matches!(client.get("mail", b"wrong"), Err(Error::Tamper)));
        client.put("other", b"passphrase", b"second").unwrap();
        client.remove("other").unwrap();
        assert_eq!(client.list().unwrap(), vec![String::from("mail")]);
        assert!(client.remove("missing").is_err());
    }

    #[test]
    fn server_stores_no_plaintext_and_rejects_bad_names() {
        let dir = TempDir::new("secstore-store").unwrap();
        let server = StoreServer::new(dir.path());
        let vault = seal_random(b"p", b"the plaintext").unwrap().to_bytes();
        let reply = server.handle(&Request::Put {
            user: String::from("glenda"),
            name: String::from("key"),
            vault: vault.clone(),
        });
        assert_eq!(reply, Response::Ok(Vec::new()));
        let stored = fs::read(dir.join("glenda").join("key")).unwrap();
        assert_eq!(stored, vault);
        assert!(!String::from_utf8_lossy(&stored).contains("the plaintext"));
        let reply = server.handle(&Request::Put {
            user: String::from("../escape"),
            name: String::from("x"),
            vault: Vec::new(),
        });
        assert!(matches!(reply, Response::Err(_)));
        let inventory = inventory(dir.path()).unwrap();
        assert_eq!(inventory["glenda"], vec![String::from("key")]);
    }

    #[test]
    fn request_response_encoding_round_trips() {
        let request =
            Request::Put { user: String::from("u"), name: String::from("n"), vault: vec![1, 2, 3] };
        assert_eq!(Request::from_bytes(&request.to_bytes()).unwrap(), request);
        let response = Response::Ok(vec![4, 5]);
        assert_eq!(Response::from_bytes(&response.to_bytes()).unwrap(), response);
        assert!(Request::from_bytes(&[9, 0, 0, 0, 0, 0, 0]).is_err());
        assert!(Response::from_bytes(&[0, 0]).is_err());
    }

    #[test]
    fn framed_stream_channel_round_trips() {
        use std::net::{TcpListener, TcpStream};
        let dir = TempDir::new("secstore-stream").unwrap();
        let server = StoreServer::new(dir.path());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            serve_stream(stream, &server, "u").unwrap();
        });
        let stream = TcpStream::connect(address).unwrap();
        let mut client = SecStore::new(StreamChannel { stream }, "u");
        client.put("n", b"p", b"over the wire").unwrap();
        let secret = client.get("n", b"p").unwrap();
        assert_eq!(&secret[..], b"over the wire");
        drop(client);
        let _ = handle.join();
    }

    #[test]
    fn a_stream_serves_only_its_authenticated_user() {
        use std::net::{TcpListener, TcpStream};
        let dir = TempDir::new("secstore-authz").unwrap();
        let server = StoreServer::new(dir.path());
        server.handle(&Request::Put { user: "b".into(), name: "n".into(), vault: b"bs secret".to_vec() });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for who in ["a", ""] {
                let (stream, _) = listener.accept().unwrap();
                serve_stream(stream, &server, who).unwrap();
            }
        });
        for _ in 0..2 {
            let mut channel = StreamChannel { stream: TcpStream::connect(address).unwrap() };
            for request in [
                Request::Get { user: "b".into(), name: "n".into() },
                Request::Remove { user: "b".into(), name: "n".into() },
                Request::List { user: "b".into() },
            ] {
                let reply = Response::from_bytes(&channel.call(&request.to_bytes()).unwrap()).unwrap();
                assert!(matches!(reply, Response::Err(ref e) if e.starts_with("permission denied")), "{reply:?}");
            }
        }
        let _ = handle.join();
        assert!(dir.path().join("b").join("n").exists());
    }
}
