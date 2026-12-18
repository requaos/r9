//! imap4d's LOGIN through factotum (Harvey ip/imap4d imap4d.c loginCmd,
//! passCR; auth.c passLogin, setupuser).  `-p` answers factotum's cram
//! challenge with HMAC-MD5 of the password, `-c` hands the client a p9cr
//! challenge to encrypt and checks the next LOGIN's password as the
//! response.  On success the process becomes the user (auth_chuid) and
//! that user's mailbox is loaded.

use r9_cmdlib::auth::{AuthInfo, AuthRpc, Chalstate, Identity, auth_challenge, auth_chuid};
use r9_cmdlib::quote;

use crate::imap::{ImapAuth, Mailboxes, Refusal};
use crate::md5::{hex, hmac_md5};

/// Which password check `-p` or `-c` selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `-p`: passLogin, `proto=cram role=server`.
    Cram,
    /// `-c`: passCR, `proto=p9cr role=server user=...`.
    ChallengeResponse,
}

/// LOGIN checked by factotum.
pub struct FactotumLogin<A, F, I, L>
where
    A: AuthRpc,
    F: FnMut() -> Result<A, String>,
    I: Identity,
    L: FnMut(&str) -> Result<Mailboxes, String>,
{
    mode: Mode,
    rpc: F,
    id: I,
    load: L,
    ch: Option<Chalstate<A>>,
}

impl<A, F, I, L> FactotumLogin<A, F, I, L>
where
    A: AuthRpc,
    F: FnMut() -> Result<A, String>,
    I: Identity,
    L: FnMut(&str) -> Result<Mailboxes, String>,
{
    pub fn new(mode: Mode, rpc: F, id: I, load: L) -> Self {
        Self { mode, rpc, id, load, ch: None }
    }

    /// The identity, for inspection.
    pub fn identity(&self) -> &I {
        &self.id
    }

    fn setupuser(&mut self, ai: &AuthInfo) -> Result<Mailboxes, Refusal> {
        auth_chuid(ai, None, &mut self.id).map_err(|e| Refusal::new(format!("user auth failed: {e}")))?;
        (self.load)(&ai.cuid).map_err(|e| Refusal::new(format!("can't open user's mailbox: {e}")))
    }

    fn pass_login(&mut self, user: &str, secret: &str) -> Result<Mailboxes, Refusal> {
        let failed = || Refusal::new("LOGIN failed check");
        let ch = (self.rpc)().and_then(|rpc| auth_challenge(rpc, "proto=cram role=server")).map_err(|_| failed())?;
        let response = hex(&hmac_md5(&ch.chal, secret.as_bytes()));
        let ai = ch.respond(Some(user), response.as_bytes()).map_err(|_| failed())?;
        self.setupuser(&ai)
    }

    fn pass_cr(&mut self, user: &str, response: &str) -> Result<Mailboxes, Refusal> {
        if let Some(ch) = self.ch.take() {
            let resp: String = response.chars().take(63).collect();
            if let Ok(ai) = ch.respond(None, resp.as_bytes()) {
                return self.setupuser(&ai);
            }
        }
        let params = format!("proto=p9cr role=server user={}", quote(user));
        let alert = match (self.rpc)().and_then(|rpc| auth_challenge(rpc, &params)) {
            Ok(ch) => {
                let text = format!(" encrypt challenge: {}", ch.chal_text());
                self.ch = Some(ch);
                text
            }
            Err(_) => "can't get challenge".into(),
        };
        Err(Refusal { alert: Some(alert), text: "LOGIN failed".into() })
    }
}

impl<A, F, I, L> ImapAuth for FactotumLogin<A, F, I, L>
where
    A: AuthRpc,
    F: FnMut() -> Result<A, String>,
    I: Identity,
    L: FnMut(&str) -> Result<Mailboxes, String>,
{
    fn login(&mut self, user: &str, password: &str) -> Result<Mailboxes, Refusal> {
        match self.mode {
            Mode::Cram => self.pass_login(user, password),
            Mode::ChallengeResponse => self.pass_cr(user, password),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imap::{ImapServer, ImapState, NoPlaintext};
    use r9_cmdlib::auth::encode_authinfo;
    use r9_cmdlib::auth::mock::{NoFactotum, RecordingIdentity, ScriptRpc};
    use std::collections::BTreeMap;

    fn ok_ai(cuid: &str) -> Vec<u8> {
        let ai = AuthInfo { cuid: cuid.into(), suid: "glenda".into(), cap: format!("glenda@{cuid}@k"), secret: vec![] };
        let mut out = b"ok ".to_vec();
        out.extend_from_slice(&encode_authinfo(&ai));
        out
    }

    fn loader(user: &str) -> Result<Mailboxes, String> {
        let mut boxes = BTreeMap::new();
        boxes.insert(format!("box-of-{user}"), Vec::new());
        Ok(boxes)
    }

    #[test]
    fn default_imap4d_refuses_every_plaintext_login() {
        let mut server = ImapServer::new(Box::new(NoPlaintext));
        for line in ["A1 LOGIN glenda \"\"", "A2 LOGIN glenda secret"] {
            let reply = server.command(line);
            assert!(reply.last().unwrap().contains("NO LOGIN plaintext passwords disallowed"), "{reply:?}");
        }
        assert_eq!(server.state(), ImapState::NotAuthenticated);
        assert!(server.command("A3 SELECT INBOX")[0].contains("BAD"));
    }

    #[test]
    fn cram_login_without_factotum_is_refused() {
        let auth = FactotumLogin::new(Mode::Cram, || Ok(NoFactotum), RecordingIdentity::default(), loader);
        let mut server = ImapServer::new(Box::new(auth));
        assert!(server.command("A1 LOGIN glenda \"\"").last().unwrap().contains("NO LOGIN failed check"));
        assert_eq!(server.state(), ImapState::NotAuthenticated);
    }

    #[test]
    fn cram_login_with_the_right_secret_succeeds() {
        let chal = b"<1896.697170952@postoffice.example.net>";
        let digest = hex(&hmac_md5(chal, b"tanstaaftanstaaf"));
        let mut ok_chal = b"ok ".to_vec();
        ok_chal.extend_from_slice(chal);
        let script = |verdict: &[u8]| {
            ScriptRpc::new()
                .expect("start", b"proto=cram role=server", b"ok")
                .expect("read", b"", &ok_chal)
                .expect("write", b"norbert", b"ok")
                .expect("write", digest.as_bytes(), verdict)
                .expect("read", b"", b"done")
                .expect("authinfo", b"", &ok_ai("norbert"))
        };
        let mut wrong = Some(script(b"error bad response"));
        let mut auth = FactotumLogin::new(Mode::Cram, move || wrong.take().ok_or("used".to_string()), RecordingIdentity::default(), loader);
        assert!(auth.login("norbert", "tanstaaftanstaaf").is_err());
        assert!(auth.identity().caps.is_empty());

        let mut right = Some(script(b"ok"));
        let auth = FactotumLogin::new(Mode::Cram, move || right.take().ok_or("used".to_string()), RecordingIdentity::default(), loader);
        let mut server = ImapServer::new(Box::new(auth));
        assert!(server.command("A1 LOGIN norbert tanstaaftanstaaf").last().unwrap().starts_with("A1 OK"));
        assert_eq!(server.state(), ImapState::Authenticated);
        assert!(server.mailbox("box-of-norbert").is_some());
    }

    #[test]
    fn challenge_response_login_takes_two_logins() {
        let mut scripts = vec![
            ScriptRpc::new()
                .expect("start", b"proto=p9cr role=server user=norbert", b"ok")
                .expect("read", b"", b"ok 4711")
                .expect("write", b"cafebabe", b"ok")
                .expect("read", b"", b"done")
                .expect("authinfo", b"", &ok_ai("norbert")),
        ];
        let mut auth = FactotumLogin::new(
            Mode::ChallengeResponse,
            move || scripts.pop().ok_or("used".to_string()),
            RecordingIdentity::default(),
            loader,
        );
        let first = auth.login("norbert", "anything").unwrap_err();
        assert_eq!(first.alert.as_deref(), Some(" encrypt challenge: 4711"));
        assert!(auth.identity().caps.is_empty());
        assert!(auth.login("norbert", "cafebabe").unwrap().contains_key("box-of-norbert"));
        assert_eq!(auth.identity().caps, ["glenda@norbert@k"]);
        assert_eq!(auth.identity().namespaces, [("norbert".to_string(), None)]);

        let mut none = FactotumLogin::new(Mode::ChallengeResponse, || Ok(NoFactotum), RecordingIdentity::default(), loader);
        assert_eq!(none.login("glenda", "").unwrap_err().alert.as_deref(), Some("can't get challenge"));
    }
}
