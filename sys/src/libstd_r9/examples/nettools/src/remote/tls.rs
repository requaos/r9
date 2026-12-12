//! `tlsclient`/`tlssrv` — real TLS 1.2/1.3 through `rustls` and the
//! pure-Rust `rustls-rustcrypto` provider.  `-a` keeps the legacy `R9TL`
//! tunnel (ChaCha20 + keyed BLAKE3 + HKDF-SHA256) for old peers; its wire
//! carries a magic, the frame kind and sequence, the ciphertext and a tag,
//! and a replayed sequence is refused.

use std::io::{BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;

use crypto::kdf::{hkdf_expand, hkdf_extract};
use crypto::mac::{blake3_keyed, verify_keyed};
use crypto::page::chacha20_xor;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore,
    ServerConfig, ServerConnection, SignatureScheme, StreamOwned,
};
use sha2::{Digest, Sha256};
use spki::der::Decode as _;

use crate::cli::Args;

pub const MAGIC: [u8; 4] = *b"R9TL";
pub const VERSION: u8 = 1;
pub const MAX_FRAME: usize = 1 << 20;
pub const TAG_LEN: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Data = 1,
    Close = 2,
    Ping = 3,
}

impl Kind {
    fn from_u8(v: u8) -> Option<Kind> {
        Some(match v {
            1 => Kind::Data,
            2 => Kind::Close,
            3 => Kind::Ping,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub seq: u64,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Keys {
    send_key: [u8; 32],
    recv_key: [u8; 32],
    send_nonce: [u8; 4],
    recv_nonce: [u8; 4],
    send_mac: [u8; 32],
    recv_mac: [u8; 32],
}

fn expand(prk: &[u8; 32], info: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    hkdf_expand(prk, info, &mut out).expect("32 bytes is under the HKDF limit");
    out
}

/// Derive a direction's keys from the shared secret and the side.
pub fn derive(secret: &[u8], client: bool) -> Keys {
    let prk = hkdf_extract(b"r9-aead-v1", secret);
    let c2s_key = expand(&prk, b"client to server key");
    let s2c_key = expand(&prk, b"server to client key");
    let c2s_nonce = {
        let mut n = [0u8; 4];
        n.copy_from_slice(&expand(&prk, b"client nonce")[..4]);
        n
    };
    let s2c_nonce = {
        let mut n = [0u8; 4];
        n.copy_from_slice(&expand(&prk, b"server nonce")[..4]);
        n
    };
    let c2s_mac = expand(&prk, b"client mac");
    let s2c_mac = expand(&prk, b"server mac");
    if client {
        Keys {
            send_key: c2s_key,
            recv_key: s2c_key,
            send_nonce: c2s_nonce,
            recv_nonce: s2c_nonce,
            send_mac: c2s_mac,
            recv_mac: s2c_mac,
        }
    } else {
        Keys {
            send_key: s2c_key,
            recv_key: c2s_key,
            send_nonce: s2c_nonce,
            recv_nonce: c2s_nonce,
            send_mac: s2c_mac,
            recv_mac: c2s_mac,
        }
    }
}

pub fn nonce(prefix: [u8; 4], seq: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..4].copy_from_slice(&prefix);
    n[4..].copy_from_slice(&seq.to_be_bytes());
    n
}

/// A tunnel over one stream.
pub struct Tunnel<S: Read + Write> {
    io: S,
    keys: Keys,
    send_seq: u64,
    recv_seq: u64,
    closed: bool,
}

impl<S: Read + Write> Tunnel<S> {
    pub fn new(io: S, secret: &[u8], client: bool) -> Tunnel<S> {
        Tunnel { io, keys: derive(secret, client), send_seq: 0, recv_seq: 0, closed: false }
    }

    pub fn write(&mut self, kind: Kind, payload: &[u8]) -> Result<(), String> {
        if payload.len() > MAX_FRAME {
            return Err("tunnel frame too large".into());
        }
        let seq = self.send_seq;
        self.send_seq += 1;
        let mut ciphertext = payload.to_vec();
        chacha20_xor(&self.keys.send_key, &nonce(self.keys.send_nonce, seq), 0, &mut ciphertext)
            .map_err(|e| format!("chacha: {e:?}"))?;
        let mut header = Vec::with_capacity(17);
        header.extend_from_slice(&MAGIC);
        header.push(kind as u8);
        header.extend_from_slice(&seq.to_be_bytes());
        header.extend_from_slice(&(ciphertext.len() as u32).to_be_bytes());
        let mut signed = header.clone();
        signed.extend_from_slice(&ciphertext);
        let tag = blake3_keyed(&self.keys.send_mac, &signed);
        self.io.write_all(&header).map_err(|e| e.to_string())?;
        self.io.write_all(&ciphertext).map_err(|e| e.to_string())?;
        self.io.write_all(&tag).map_err(|e| e.to_string())?;
        self.io.flush().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn read(&mut self) -> Result<Option<Frame>, String> {
        let mut header = [0u8; 17];
        match self.io.read_exact(&mut header) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e.to_string()),
        }
        if header[..4] != MAGIC {
            return Err("bad tunnel magic".into());
        }
        let Some(kind) = Kind::from_u8(header[4]) else { return Err("bad tunnel kind".into()) };
        let seq = u64::from_be_bytes(header[5..13].try_into().unwrap());
        let len = u32::from_be_bytes(header[13..17].try_into().unwrap()) as usize;
        if len > MAX_FRAME {
            return Err("tunnel frame too large".into());
        }
        if kind != Kind::Ping && seq < self.recv_seq {
            return Err("replayed tunnel frame".into());
        }
        let mut ciphertext = vec![0u8; len];
        self.io.read_exact(&mut ciphertext).map_err(|e| e.to_string())?;
        let mut tag = [0u8; TAG_LEN];
        self.io.read_exact(&mut tag).map_err(|e| e.to_string())?;
        let mut signed = header.to_vec();
        signed.extend_from_slice(&ciphertext);
        verify_keyed(&self.keys.recv_mac, &signed, &tag)
            .map_err(|_| "tunnel tag mismatch".to_string())?;
        let mut payload = ciphertext;
        chacha20_xor(&self.keys.recv_key, &nonce(self.keys.recv_nonce, seq), 0, &mut payload)
            .map_err(|e| format!("chacha: {e:?}"))?;
        self.recv_seq = self.recv_seq.max(seq + 1);
        if kind == Kind::Close {
            self.closed = true;
        }
        Ok(Some(Frame { kind, seq, payload }))
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }
}

fn handshake<S: Read + Write>(io: &mut S, client: bool) -> Result<(), String> {
    let hello = b"R9TLS1\n";
    io.write_all(hello).map_err(|e| e.to_string())?;
    io.flush().map_err(|e| e.to_string())?;
    let mut buf = [0u8; 7];
    io.read_exact(&mut buf).map_err(|e| format!("tunnel handshake: {e}"))?;
    if &buf != hello {
        return Err("tunnel handshake refused".into());
    }
    let _ = client;
    Ok(())
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls_rustcrypto::provider())
}

fn read_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if data.starts_with(b"-----BEGIN") {
        let mut reader = BufReader::new(&data[..]);
        let certs: Vec<_> = rustls_pemfile::certs(&mut reader)
            .collect::<Result<_, _>>()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if certs.is_empty() {
            return Err(format!("{}: no certificates", path.display()));
        }
        return Ok(certs);
    }
    Ok(vec![CertificateDer::from(data)])
}

fn read_key(path: &Path) -> Result<PrivateKeyDer<'static>, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if data.starts_with(b"-----BEGIN") {
        let mut reader = BufReader::new(&data[..]);
        return rustls_pemfile::private_key(&mut reader)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .ok_or_else(|| format!("{}: no private key", path.display()));
    }
    PrivateKeyDer::try_from(data).map_err(|e| format!("{}: {e}", path.display()))
}

/// Policy for `-t` (pin a SHA-256 certificate thumbprint) and `-i`
/// (accept any certificate).  Handshake signatures are still verified.
#[derive(Debug)]
struct PolicyVerifier {
    provider: Arc<rustls::crypto::CryptoProvider>,
    thumbprint: Option<[u8; 32]>,
    insecure: bool,
}

impl PolicyVerifier {
    fn verify_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
        tls13: bool,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let parsed = rustls::server::ParsedCertificate::try_from(cert)?;
        let spki_der = parsed.subject_public_key_info();
        let spki = spki::SubjectPublicKeyInfoRef::from_der(spki_der.as_ref())
            .map_err(|_| rustls::Error::InvalidCertificate(CertificateError::BadEncoding))?;
        let key = spki.subject_public_key.raw_bytes();
        let algs = self
            .provider
            .signature_verification_algorithms
            .mapping
            .iter()
            .find(|(scheme, _)| *scheme == dss.scheme)
            .map(|(_, algs)| *algs)
            .unwrap_or(&[]);
        let accepted = if tls13 {
            algs.first().is_some_and(|alg| alg.verify_signature(key, message, dss.signature()).is_ok())
        } else {
            algs.iter().any(|alg| alg.verify_signature(key, message, dss.signature()).is_ok())
        };
        if accepted {
            Ok(HandshakeSignatureValid::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure))
        }
    }
}

impl ServerCertVerifier for PolicyVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if let Some(want) = self.thumbprint {
            let got: [u8; 32] = Sha256::digest(end_entity.as_ref()).into();
            if got != want {
                return Err(rustls::Error::InvalidCertificate(
                    CertificateError::ApplicationVerificationFailure,
                ));
            }
        } else if !self.insecure {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.verify_signature(message, cert, dss, false)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.verify_signature(message, cert, dss, true)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

fn client_config(
    roots: Option<&Path>,
    thumbprint: Option<[u8; 32]>,
    insecure: bool,
) -> Result<ClientConfig, String> {
    let provider = provider();
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("tls: {e}"))?;
    if let Some(path) = roots {
        let mut store = RootCertStore::empty();
        for cert in read_certs(path)? {
            store.add(cert).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        return Ok(builder.with_root_certificates(store).with_no_client_auth());
    }
    if insecure || thumbprint.is_some() {
        let verifier = Arc::new(PolicyVerifier { provider, thumbprint, insecure });
        return Ok(builder
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth());
    }
    Err("tlsclient: give -r roots.pem, -t sha256-thumbprint, or -i".into())
}

fn server_config(
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<ServerConfig, String> {
    ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("tls: {e}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("tls server cert: {e}"))
}

fn parse_thumbprint(text: &str) -> Option<[u8; 32]> {
    let hex: String = text.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn legacy_args(args: &[String]) -> Vec<String> {
    args.iter()
        .map(|arg| if arg == "--r9-aead" { "-a".to_string() } else { arg.clone() })
        .collect()
}

fn pump_tls<S: Read + Write>(
    io: &mut S,
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
) -> i32 {
    let mut buf = [0u8; 8192];
    loop {
        let n = match stdin.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        if io.write_all(&buf[..n]).is_err() || io.flush().is_err() {
            return 1;
        }
        loop {
            match io.read(&mut buf) {
                Ok(0) => return 0,
                Ok(n) => {
                    if stdout.write_all(&buf[..n]).is_err() {
                        return 1;
                    }
                    let _ = stdout.flush();
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => break,
                Err(_) => return 1,
            }
        }
    }
    let _ = io.flush();
    0
}

/// `tlsclient [-a] [-k key] [-r roots.pem] [-t thumbprint] [-i] dialstring`:
/// a real TLS 1.2/1.3 client, or the legacy `R9TL` tunnel with `-a`.
pub fn cmd_tlsclient(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let args = legacy_args(args);
    let a = match Args::parse(&args, "krt") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "tlsclient: {e}");
            return 2;
        }
    };
    let Some(dial) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: tlsclient [-a|--r9-aead] [-k key] [-r roots.pem] [-t thumbprint] [-i] host!port");
        return 2;
    };
    let (host, port) = match crate::addr::parse_dial(dial) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(stderr, "tlsclient: {e}");
            return 2;
        }
    };
    let mut stream = match TcpStream::connect((host.as_str(), port)) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "tlsclient: {e}");
            return 1;
        }
    };
    if a.has('a') {
        let secret = a.value('k').unwrap_or("r9-default-tunnel-key");
        if let Err(e) = handshake(&mut stream, true) {
            let _ = writeln!(stderr, "tlsclient: {e}");
            return 1;
        }
        let mut tunnel = Tunnel::new(stream, secret.as_bytes(), true);
        let mut buf = [0u8; 8192];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tunnel.write(Kind::Data, &buf[..n]).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
            match tunnel.read() {
                Ok(Some(frame)) if frame.kind == Kind::Data => {
                    let _ = stdout.write_all(&frame.payload);
                    let _ = stdout.flush();
                }
                Ok(Some(frame)) if frame.kind == Kind::Close => break,
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
        let _ = tunnel.write(Kind::Close, &[]);
        return 0;
    }
    let thumbprint = match a.value('t').map(parse_thumbprint) {
        Some(Some(t)) => Some(t),
        Some(None) => {
            let _ = writeln!(stderr, "tlsclient: -t needs a 64-digit SHA-256 thumbprint");
            return 2;
        }
        None => None,
    };
    let config = match client_config(a.value('r').map(Path::new), thumbprint, a.has('i')) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(stderr, "tlsclient: {e}");
            return 2;
        }
    };
    let name = match ServerName::try_from(host.clone()) {
        Ok(n) => n,
        Err(e) => {
            let _ = writeln!(stderr, "tlsclient: {host}: {e}");
            return 1;
        }
    };
    let conn = match ClientConnection::new(Arc::new(config), name) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(stderr, "tlsclient: {e}");
            return 1;
        }
    };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(1)));
    let mut tls = StreamOwned::new(conn, stream);
    pump_tls(&mut tls, stdin, stdout)
}

fn serve_tls(stream: TcpStream, config: Arc<ServerConfig>) {
    let conn = match ServerConnection::new(config) {
        Ok(c) => c,
        Err(_) => return,
    };
    let mut tls = StreamOwned::new(conn, stream);
    let mut buf = [0u8; 8192];
    loop {
        match tls.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                if tls.write_all(&buf[..n]).is_err() {
                    return;
                }
                let _ = tls.flush();
            }
        }
    }
}

/// `tlssrv [-a] [-k key] [-c cert] [-K key] [-l addr] [-1]`: a real TLS
/// 1.2/1.3 echo server, or the legacy `R9TL` tunnel with `-a`.
pub fn cmd_tlssrv(args: &[String], stderr: &mut dyn Write) -> i32 {
    let args = legacy_args(args);
    let a = match Args::parse(&args, "klcKr") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "tlssrv: {e}");
            return 2;
        }
    };
    let addr = a.value('l').unwrap_or("0.0.0.0:443");
    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(stderr, "tlssrv: bind {addr}: {e}");
            return 1;
        }
    };
    let one = a.has('1');
    if a.has('a') {
        let secret = a.value('k').unwrap_or("r9-default-tunnel-key");
        for conn in listener.incoming() {
            let Ok(mut stream) = conn else { continue };
            if handshake(&mut stream, false).is_err() {
                continue;
            }
            let mut tunnel = Tunnel::new(stream, secret.as_bytes(), false);
            serve_tunnel(&mut tunnel);
            if one {
                return 0;
            }
        }
        return 0;
    }
    let (Some(cert), Some(key)) = (a.value('c'), a.value('K')) else {
        let _ = writeln!(stderr, "tlssrv: real TLS needs -c cert.pem and -K key.pem (or -a/--r9-aead for R9TL)");
        return 2;
    };
    let config = match (read_certs(Path::new(cert)), read_key(Path::new(key))) {
        (Ok(certs), Ok(key)) => match server_config(certs, key) {
            Ok(c) => Arc::new(c),
            Err(e) => {
                let _ = writeln!(stderr, "tlssrv: {e}");
                return 1;
            }
        },
        (Err(e), _) | (_, Err(e)) => {
            let _ = writeln!(stderr, "tlssrv: {e}");
            return 1;
        }
    };
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        serve_tls(stream, config.clone());
        if one {
            return 0;
        }
    }
    0
}

fn serve_tunnel<S: Read + Write>(tunnel: &mut Tunnel<S>) {
    loop {
        match tunnel.read() {
            Ok(Some(frame)) if frame.kind == Kind::Data => {
                if tunnel.write(Kind::Data, &frame.payload).is_err() {
                    return;
                }
            }
            Ok(Some(frame)) if frame.kind == Kind::Close => return,
            Ok(Some(_)) => {}
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_encrypt_and_verify() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut client = Tunnel::new(a, b"secret", true);
        let mut server = Tunnel::new(b, b"secret", false);
        client.write(Kind::Data, b"hello tunnel").unwrap();
        let f = server.read().unwrap().unwrap();
        assert_eq!(f.payload, b"hello tunnel");
        server.write(Kind::Ping, b"").unwrap();
        assert_eq!(client.read().unwrap().unwrap().kind, Kind::Ping);
    }

    #[test]
    fn a_tampered_frame_is_refused() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut client = Tunnel::new(a, b"secret", true);
        client.write(Kind::Data, b"data").unwrap();
        drop(client);
        let mut bytes = Vec::new();
        (&b).read_to_end(&mut bytes).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        let mut server = Tunnel::new(std::io::Cursor::new(bytes), b"secret", false);
        assert!(server.read().is_err());
    }

    #[test]
    fn replay_is_refused() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut client = Tunnel::new(a, b"secret", true);
        client.write(Kind::Data, b"once").unwrap();
        drop(client);
        let mut bytes = Vec::new();
        (&b).read_to_end(&mut bytes).unwrap();
        let doubled = [bytes.clone(), bytes].concat();
        let mut server = Tunnel::new(std::io::Cursor::new(doubled), b"secret", false);
        assert_eq!(server.read().unwrap().unwrap().payload, b"once");
        assert!(server.read().is_err());
    }

    fn tls_configs(
        version: &'static rustls::SupportedProtocolVersion,
    ) -> (Arc<ServerConfig>, Arc<ClientConfig>) {
        let cert = include_bytes!("../../tests/data/tls-cert.der").to_vec();
        let key = include_bytes!("../../tests/data/tls-key.der").to_vec();
        let certs = vec![CertificateDer::from(cert)];
        let key = PrivateKeyDer::try_from(key).unwrap();
        let server = ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[version])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap();
        let verifier = PolicyVerifier { provider: provider(), thumbprint: None, insecure: true };
        let client = ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[version])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        (Arc::new(server), Arc::new(client))
    }

    #[test]
    fn long_r9_aead_flag_maps_to_the_short_one() {
        let args = legacy_args(&["--r9-aead".into(), "host!22".into()]);
        let parsed = Args::parse(&args, "krt").unwrap();
        assert!(parsed.has('a'));
        assert_eq!(parsed.operand(0), Some("host!22"));
    }

    #[test]
    fn pem_cert_key_and_thumbprint_parse() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
        assert_eq!(read_certs(&data.join("tls-cert.pem")).unwrap().len(), 1);
        assert!(read_key(&data.join("tls-key.pem")).is_ok());
        assert_eq!(parse_thumbprint(&"ab".repeat(32)), Some([0xab; 32]));
        assert!(parse_thumbprint("not-a-thumbprint").is_none());
    }

    #[test]
    fn rustls_loopback_with_root_store() {
        let cert = include_bytes!("../../tests/data/tls-cert.der").to_vec();
        let key = include_bytes!("../../tests/data/tls-key.der").to_vec();
        let ca = include_bytes!("../../tests/data/tls-ca-cert.der").to_vec();
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(ca)).unwrap();
        let server = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(cert)], PrivateKeyDer::try_from(key).unwrap())
            .unwrap();
        let client = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            let conn = ServerConnection::new(Arc::new(server)).unwrap();
            let mut tls = StreamOwned::new(conn, sock);
            let mut buf = [0u8; 5];
            tls.read_exact(&mut buf).unwrap();
            assert_eq!(&buf, b"hello");
            tls.write_all(b"world").unwrap();
        });
        let sock = TcpStream::connect(addr).unwrap();
        let name = ServerName::try_from("localhost").unwrap();
        let conn = ClientConnection::new(Arc::new(client), name).unwrap();
        let mut tls = StreamOwned::new(conn, sock);
        tls.write_all(b"hello").unwrap();
        tls.flush().unwrap();
        let mut buf = [0u8; 5];
        tls.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"world");
        server.join().unwrap();
    }

    #[test]
    fn rustls_loopback_tls12_and_tls13() {
        for (version, want) in [
            (&rustls::version::TLS13, rustls::ProtocolVersion::TLSv1_3),
            (&rustls::version::TLS12, rustls::ProtocolVersion::TLSv1_2),
        ] {
            let (server_config, client_config) = tls_configs(version);
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (sock, _) = listener.accept().unwrap();
                let conn = ServerConnection::new(server_config).unwrap();
                let mut tls = StreamOwned::new(conn, sock);
                let mut buf = [0u8; 5];
                tls.read_exact(&mut buf).unwrap();
                assert_eq!(&buf, b"hello");
                tls.write_all(b"world").unwrap();
                tls.flush().unwrap();
            });
            let sock = TcpStream::connect(addr).unwrap();
            let name = ServerName::try_from("localhost").unwrap();
            let conn = ClientConnection::new(client_config, name).unwrap();
            let mut tls = StreamOwned::new(conn, sock);
            tls.write_all(b"hello").unwrap();
            tls.flush().unwrap();
            let mut buf = [0u8; 5];
            tls.read_exact(&mut buf).unwrap();
            assert_eq!(&buf, b"world");
            assert_eq!(tls.conn.protocol_version(), Some(want));
            server.join().unwrap();
        }
    }
}
