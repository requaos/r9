//! libauth's server half: `auth_rpc`, `fauth_proxy`, `auth_challenge` /
//! `auth_response`, `auth_getinfo` and `auth_chuid` (Harvey
//! `sys/src/libauth`), over a [`AuthRpc`] so a test can stand in for
//! `/mnt/factotum/rpc` and an [`Identity`] so it can stand in for
//! `#¤/capuse` and newns.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};

/// libauth's `AuthRpcMax`.
pub const AUTH_RPC_MAX: usize = 4096;

/// The factotum rpc file.
pub const FACTOTUM_RPC: &str = "/mnt/factotum/rpc";

/// The kernel's capability-use file.
pub const CAPUSE: &str = "#¤/capuse";

/// An `auth_rpc` reply class (`auth_rpc.c` `tab`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ar {
    Ok,
    Done,
    Error,
    NeedKey,
    BadKey,
    Phase,
    TooSmall,
}

/// A classified reply: its class and the bytes after the verb.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub kind: Ar,
    pub arg: Vec<u8>,
}

impl Reply {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.arg).into_owned()
    }
}

/// `classify`: a factotum reply into its class.
pub fn classify(buf: &[u8]) -> Result<Reply, String> {
    const TAB: &[(&[u8], Ar)] = &[
        (b"ok", Ar::Ok),
        (b"done", Ar::Done),
        (b"error", Ar::Error),
        (b"needkey", Ar::NeedKey),
        (b"badkey", Ar::BadKey),
        (b"phase", Ar::Phase),
        (b"toosmall", Ar::TooSmall),
    ];
    for (verb, kind) in TAB {
        let len = verb.len();
        if buf.len() >= len && &buf[..len] == *verb && (buf.len() == len || buf[len] == b' ') {
            let arg = if buf.len() == len { Vec::new() } else { buf[len + 1..].to_vec() };
            return Ok(Reply { kind: *kind, arg });
        }
    }
    Err(format!("malformed rpc response: {}", String::from_utf8_lossy(buf)))
}

/// One factotum conversation.
pub trait AuthRpc {
    /// `auth_rpc(rpc, verb, arg)`.
    fn rpc(&mut self, verb: &str, arg: &[u8]) -> Result<Reply, String>;
}

/// The live conversation over `/mnt/factotum/rpc` (or any read/write file).
pub struct FactotumRpc<F: Read + Write> {
    file: F,
}

impl FactotumRpc<File> {
    /// Open `/mnt/factotum/rpc`.
    pub fn open() -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(FACTOTUM_RPC)
            .map_err(|e| format!("opening {FACTOTUM_RPC}: {e}"))?;
        Ok(Self { file })
    }
}

impl<F: Read + Write> FactotumRpc<F> {
    pub fn new(file: F) -> Self {
        Self { file }
    }
}

impl<F: Read + Write> AuthRpc for FactotumRpc<F> {
    fn rpc(&mut self, verb: &str, arg: &[u8]) -> Result<Reply, String> {
        if verb.len() + 1 + arg.len() > AUTH_RPC_MAX {
            return Err("rpc too big".into());
        }
        let mut msg = Vec::with_capacity(verb.len() + 1 + arg.len());
        msg.extend_from_slice(verb.as_bytes());
        msg.push(b' ');
        msg.extend_from_slice(arg);
        let n = self.file.write(&msg).map_err(|e| format!("auth_rpc write: {e}"))?;
        if n != msg.len() {
            return Err("auth_rpc short write".into());
        }
        let mut buf = vec![0u8; AUTH_RPC_MAX];
        let n = self.file.read(&mut buf).map_err(|e| format!("auth_rpc read: {e}"))?;
        classify(&buf[..n])
    }
}

/// `AuthInfo`: who the peer proved to be.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuthInfo {
    pub cuid: String,
    pub suid: String,
    pub cap: String,
    pub secret: Vec<u8>,
}

impl Drop for AuthInfo {
    fn drop(&mut self) {
        self.secret.iter_mut().for_each(|b| *b = 0);
        core::hint::black_box(&self.secret);
    }
}

/// `convM2AI`: four little-endian 16-bit length-prefixed strings.
pub fn decode_authinfo(wire: &[u8]) -> Option<AuthInfo> {
    let mut pos = 0usize;
    let mut next = || -> Option<Vec<u8>> {
        let len = u16::from_le_bytes([*wire.get(pos)?, *wire.get(pos + 1)?]) as usize;
        let field = wire.get(pos + 2..pos + 2 + len)?.to_vec();
        pos += 2 + len;
        Some(field)
    };
    let text = |b: Vec<u8>| String::from_utf8_lossy(&b).into_owned();
    Some(AuthInfo { cuid: text(next()?), suid: text(next()?), cap: text(next()?), secret: next()? })
}

/// `convAI2M`, for tests and mock factotums.
pub fn encode_authinfo(ai: &AuthInfo) -> Vec<u8> {
    let mut out = Vec::new();
    for field in [ai.cuid.as_bytes(), ai.suid.as_bytes(), ai.cap.as_bytes(), &ai.secret] {
        out.extend_from_slice(&(field.len() as u16).to_le_bytes());
        out.extend_from_slice(field);
    }
    out
}

/// `auth_getinfo`.
pub fn auth_getinfo<A: AuthRpc>(rpc: &mut A) -> Result<AuthInfo, String> {
    let reply = rpc.rpc("authinfo", &[])?;
    if reply.kind != Ar::Ok {
        return Err(failure("authinfo", &reply));
    }
    decode_authinfo(&reply.arg).ok_or_else(|| "bad auth info from factotum".into())
}

fn failure(verb: &str, reply: &Reply) -> String {
    match reply.kind {
        Ar::Error if reply.arg.is_empty() => format!("{verb}: unspecified rpc error"),
        Ar::Error => format!("{verb}: {}", reply.text()),
        Ar::NeedKey => format!("{verb}: needkey {}", reply.text()),
        Ar::BadKey => format!("{verb}: badkey {}", reply.text()),
        Ar::Phase => format!("{verb}: phase error {}", reply.text()),
        other => format!("{verb}: unexpected {other:?} {}", reply.text()),
    }
}

/// `fauth_proxy(fd, rpc, nil, params)`: relay factotum's protocol over a
/// conversation until it is done.  There is no getkey: a needkey is a
/// failure, as it is for Harvey's servers without a console.  Kept for
/// mesh auth (`proto=noise_ik`); no caller may use it for legacy p9any.
pub fn fauth_proxy<R: Read + ?Sized, W: Write + ?Sized, A: AuthRpc>(
    rd: &mut R,
    wr: &mut W,
    rpc: &mut A,
    params: &str,
) -> Result<AuthInfo, String> {
    let reply = rpc.rpc("start", params.as_bytes())?;
    if reply.kind != Ar::Ok {
        return Err(format!("fauth_proxy start: {}", failure("start", &reply)));
    }
    loop {
        let reply = rpc.rpc("read", &[])?;
        match reply.kind {
            Ar::Done => return auth_getinfo(rpc),
            Ar::Ok => {
                wr.write_all(&reply.arg).map_err(|e| format!("auth_proxy write fd: {e}"))?;
                wr.flush().map_err(|e| format!("auth_proxy write fd: {e}"))?;
            }
            Ar::Phase => {
                let mut buf = Vec::new();
                loop {
                    let reply = rpc.rpc("write", &buf)?;
                    match reply.kind {
                        Ar::Ok => break,
                        Ar::TooSmall => {
                            let want: usize = reply.text().trim().parse().unwrap_or(0);
                            if want > AUTH_RPC_MAX || want <= buf.len() {
                                return Err(format!("auth_proxy rpc write: toosmall {want}"));
                            }
                            let have = buf.len();
                            buf.resize(want, 0);
                            let m = rd
                                .read(&mut buf[have..])
                                .map_err(|e| format!("auth_proxy read fd: {e}"))?;
                            if m == 0 {
                                return Err("auth_proxy short read".into());
                            }
                            buf.truncate(have + m);
                        }
                        _ => return Err(format!("auth_proxy rpc write: {}", failure("write", &reply))),
                    }
                }
            }
            _ => return Err(format!("auth_proxy rpc: {}", failure("read", &reply))),
        }
    }
}

/// `Chalstate`: a started challenge/response conversation.
pub struct Chalstate<A: AuthRpc> {
    rpc: A,
    pub chal: Vec<u8>,
}

impl<A: AuthRpc> std::fmt::Debug for Chalstate<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chalstate").field("chal", &String::from_utf8_lossy(&self.chal)).finish()
    }
}

/// `auth_challenge(params)`: start the protocol and read its challenge.
pub fn auth_challenge<A: AuthRpc>(mut rpc: A, params: &str) -> Result<Chalstate<A>, String> {
    let reply = rpc.rpc("start", params.as_bytes())?;
    if reply.kind != Ar::Ok {
        return Err(failure("start", &reply));
    }
    let reply = rpc.rpc("read", &[])?;
    if reply.kind != Ar::Ok {
        return Err(failure("read", &reply));
    }
    if reply.arg.len() > 127 {
        return Err("buffer too small for challenge".into());
    }
    Ok(Chalstate { rpc, chal: reply.arg })
}

impl<A: AuthRpc> Chalstate<A> {
    /// The challenge as text.
    pub fn chal_text(&self) -> String {
        String::from_utf8_lossy(&self.chal).into_owned()
    }

    /// `auth_response`: hand factotum the (user and) response.
    pub fn respond(mut self, user: Option<&str>, resp: &[u8]) -> Result<AuthInfo, String> {
        if resp.is_empty() {
            return Err("auth_response: unspecified response length".into());
        }
        if let Some(user) = user {
            let reply = self.rpc.rpc("write", user.as_bytes())?;
            if reply.kind != Ar::Ok {
                return Err(failure("write", &reply));
            }
        }
        let reply = self.rpc.rpc("write", resp)?;
        if reply.kind != Ar::Ok {
            return Err(failure("write", &reply));
        }
        let reply = self.rpc.rpc("read", &[])?;
        if reply.kind != Ar::Done {
            return Err(format!("factotum protocol botch {:?} {}", reply.kind, reply.text()));
        }
        auth_getinfo(&mut self.rpc)
    }
}

/// What `auth_chuid` and `becomenone` change about the process.
pub trait Identity {
    /// Write a capability to `#¤/capuse`.
    fn capuse(&mut self, cap: &str) -> Result<(), String>;
    /// Remount `/srv/factotum` on `/mnt` as the new user; failure is ignored.
    fn mount_factotum(&mut self);
    /// `newns(user, file)`; `None` is `/lib/namespace`.
    fn newns(&mut self, user: &str, file: Option<&str>) -> Result<(), String>;
    /// `becomenone`: write `none` to `#c/user`.
    fn become_none(&mut self) -> Result<(), String>;
}

/// `auth_chuid(ai, ns)`: become the authenticated user.
pub fn auth_chuid<I: Identity + ?Sized>(ai: &AuthInfo, ns: Option<&str>, id: &mut I) -> Result<(), String> {
    if ai.cap.is_empty() {
        return Err("no capability".into());
    }
    id.capuse(&ai.cap).map_err(|e| format!("writing capability to {CAPUSE}: {e}"))?;
    id.mount_factotum();
    id.newns(&ai.cuid, ns)
}

/// The live `#¤/capuse` write.
pub fn write_capuse(cap: &str) -> Result<(), String> {
    let mut f = OpenOptions::new().write(true).open(CAPUSE).map_err(|e| format!("opening {CAPUSE}: {e}"))?;
    f.write_all(cap.as_bytes()).map_err(|e| e.to_string())
}

/// The live `becomenone`.
pub fn write_none() -> Result<(), String> {
    let mut f = OpenOptions::new().write(true).open("#c/user").map_err(|e| format!("opening #c/user: {e}"))?;
    f.write_all(b"none").map_err(|e| format!("becomenone: {e}"))
}

#[cfg(feature = "live")]
pub mod live;

/// Test doubles: a scripted factotum and a recording identity.
pub mod mock {
    use super::*;
    use std::collections::VecDeque;

    /// A factotum that checks each rpc against a script and answers it.
    #[derive(Debug, Default)]
    pub struct ScriptRpc {
        pub script: VecDeque<(String, Vec<u8>, Vec<u8>)>,
        pub seen: Vec<(String, Vec<u8>)>,
    }

    impl ScriptRpc {
        pub fn new() -> Self {
            Self::default()
        }
        /// Expect `verb arg` (an empty arg matches anything) and answer `reply`.
        pub fn expect(mut self, verb: &str, arg: &[u8], reply: &[u8]) -> Self {
            self.script.push_back((verb.into(), arg.to_vec(), reply.to_vec()));
            self
        }
    }

    impl AuthRpc for ScriptRpc {
        fn rpc(&mut self, verb: &str, arg: &[u8]) -> Result<Reply, String> {
            self.seen.push((verb.into(), arg.to_vec()));
            let Some((want, want_arg, reply)) = self.script.pop_front() else {
                return classify(b"error script exhausted");
            };
            if want != verb || (!want_arg.is_empty() && want_arg != arg) {
                return classify(format!("error unexpected {verb}").as_bytes());
            }
            classify(&reply)
        }
    }

    /// The factotum that the r9 image does not have: every start fails.
    #[derive(Debug, Default)]
    pub struct NoFactotum;

    impl AuthRpc for NoFactotum {
        fn rpc(&mut self, _verb: &str, _arg: &[u8]) -> Result<Reply, String> {
            Err(format!("opening {FACTOTUM_RPC}: does not exist"))
        }
    }

    /// An identity that records what was asked of it.
    #[derive(Debug, Default)]
    pub struct RecordingIdentity {
        pub caps: Vec<String>,
        pub namespaces: Vec<(String, Option<String>)>,
        pub nones: usize,
        pub fail_newns: bool,
        pub fail_none: bool,
    }

    impl Identity for RecordingIdentity {
        fn capuse(&mut self, cap: &str) -> Result<(), String> {
            self.caps.push(cap.into());
            Ok(())
        }
        fn mount_factotum(&mut self) {}
        fn newns(&mut self, user: &str, file: Option<&str>) -> Result<(), String> {
            if self.fail_newns {
                return Err("newns failed".into());
            }
            self.namespaces.push((user.into(), file.map(str::to_owned)));
            Ok(())
        }
        fn become_none(&mut self) -> Result<(), String> {
            if self.fail_none {
                return Err("becomenone: refused".into());
            }
            self.nones += 1;
            Ok(())
        }
    }

    /// Legacy: a p9any-shaped server exchange (Plan 9 ticket auth, superseded by
    /// mesh auth); only `fauth_proxy`'s own tests use it.  Send `hello`, read
    /// `n` bytes, done as `cuid`.
    pub fn p9any_server(hello: &[u8], expect_from_peer: &[u8], cuid: &str) -> ScriptRpc {
        let ai = AuthInfo { cuid: cuid.into(), suid: "glenda".into(), cap: format!("glenda@{cuid}@key"), secret: vec![7; 8] };
        let mut ok_hello = b"ok ".to_vec();
        ok_hello.extend_from_slice(hello);
        let mut ok_ai = b"ok ".to_vec();
        ok_ai.extend_from_slice(&encode_authinfo(&ai));
        let toosmall = format!("toosmall {}", expect_from_peer.len());
        ScriptRpc::new()
            .expect("start", b"proto=p9any role=server", b"ok")
            .expect("read", b"", &ok_hello)
            .expect("read", b"", b"phase")
            .expect("write", b"", toosmall.as_bytes())
            .expect("write", expect_from_peer, b"ok")
            .expect("read", b"", b"done haveai")
            .expect("authinfo", b"", &ok_ai)
    }
}

#[cfg(test)]
mod tests {
    use super::mock::*;
    use super::*;

    #[test]
    fn classify_matches_whole_verbs() {
        assert_eq!(classify(b"ok").unwrap(), Reply { kind: Ar::Ok, arg: vec![] });
        assert_eq!(classify(b"done haveai").unwrap().kind, Ar::Done);
        assert_eq!(classify(b"toosmall 12").unwrap().arg, b"12");
        assert!(classify(b"okay").is_err());
    }

    #[test]
    fn authinfo_round_trips() {
        let ai = AuthInfo { cuid: "norbert".into(), suid: "glenda".into(), cap: "c".into(), secret: vec![1, 2] };
        assert_eq!(decode_authinfo(&encode_authinfo(&ai)), Some(ai));
        assert_eq!(decode_authinfo(&[3, 0, b'a']), None);
    }

    #[test]
    fn proxy_relays_both_directions_and_returns_authinfo() {
        let mut rpc = p9any_server(b"v.2 p9sk1@dom\0", b"p9sk1 dom\0", "norbert");
        let mut from_peer: &[u8] = b"p9sk1 dom\0rest-is-not-auth";
        let mut to_peer = Vec::new();
        let ai = fauth_proxy(&mut from_peer, &mut to_peer, &mut rpc, "proto=p9any role=server").unwrap();
        assert_eq!(to_peer, b"v.2 p9sk1@dom\0");
        assert_eq!(ai.cuid, "norbert");
        assert_eq!(from_peer, b"rest-is-not-auth");
    }

    #[test]
    fn proxy_fails_when_factotum_refuses_or_is_absent() {
        let mut rpc = ScriptRpc::new().expect("start", b"", b"error no key");
        let err = fauth_proxy(&mut &b""[..], &mut Vec::new(), &mut rpc, "proto=p9any role=server").unwrap_err();
        assert!(err.contains("no key"), "{err}");
        assert!(fauth_proxy(&mut &b""[..], &mut Vec::new(), &mut NoFactotum, "proto=p9any role=server").is_err());
    }

    #[test]
    fn proxy_fails_on_peer_hangup() {
        let mut rpc = p9any_server(b"hello", b"12345", "norbert");
        let err = fauth_proxy(&mut &b"12"[..], &mut Vec::new(), &mut rpc, "proto=p9any role=server").unwrap_err();
        assert!(err.contains("short read") || err.contains("write"), "{err}");
    }

    #[test]
    fn challenge_and_response() {
        let ai = AuthInfo { cuid: "norbert".into(), suid: "glenda".into(), cap: "cap".into(), secret: vec![] };
        let mut ok_ai = b"ok ".to_vec();
        ok_ai.extend_from_slice(&encode_authinfo(&ai));
        let rpc = ScriptRpc::new()
            .expect("start", b"proto=p9cr role=server user=norbert", b"ok")
            .expect("read", b"", b"ok 12345")
            .expect("write", b"abcdef", b"ok")
            .expect("read", b"", b"done")
            .expect("authinfo", b"", &ok_ai);
        let ch = auth_challenge(rpc, "proto=p9cr role=server user=norbert").unwrap();
        assert_eq!(ch.chal_text(), "12345");
        assert_eq!(ch.respond(None, b"abcdef").unwrap().cuid, "norbert");
    }

    #[test]
    fn challenge_fails_without_the_protocol() {
        let rpc = ScriptRpc::new().expect("start", b"", b"error unknown protocol p9cr");
        assert!(auth_challenge(rpc, "proto=p9cr role=server user=x").unwrap_err().contains("unknown protocol"));
    }

    #[test]
    fn chuid_needs_a_capability_then_changes_user_and_namespace() {
        let mut id = RecordingIdentity::default();
        let none = AuthInfo::default();
        assert_eq!(auth_chuid(&none, None, &mut id).unwrap_err(), "no capability");
        assert!(id.caps.is_empty());
        let ai = AuthInfo { cuid: "norbert".into(), suid: String::new(), cap: "glenda@norbert@k".into(), secret: vec![] };
        auth_chuid(&ai, None, &mut id).unwrap();
        assert_eq!(id.caps, ["glenda@norbert@k"]);
        assert_eq!(id.namespaces, [("norbert".to_string(), None)]);
    }
}
