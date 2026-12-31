//! Single-role profile supplied by a protected launcher after the agent is isolated.

use super::{Client, Decision, Error, Profile, REFUSED, Request, Secret, SegmentRole, Server, noise_ik};
use crypto::identity::login::Login;
use crypto::identity::{
    CrlState, Domain, GROUP_LIMITS, MAX_CREDENTIAL_LEN, MAX_CRL_LEN, ParsedCredential, RootPin,
    Subject, VerifiedCrl, directory,
};
use crypto::noise_ik::{Dh25519, X25519};
use r9_identity_store::{
    Authorized, Checkpoint, Pair, PolicyLimits, Publication, RECEIPT_LEN, Source, verify_receipt,
};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 16 << 20, referenced_bytes: 64 << 20, sets: GROUP_LIMITS };

/// Destination-local capability. The transfer owner must supply a live authenticated source.
pub struct DestinationGrant<'a> {
    agent: &'a Resident,
    login: Login,
    peer: [u8; 32],
    issued: u64,
    digest: Option<[u8; 32]>,
    identity_len: usize,
}

impl DestinationGrant<'_> {
    /// Burn the permit even on a failed attempt. Recheck before invoking the installer.
    pub fn install<T>(
        &mut self,
        snapshot: &[u8],
        live: Option<Login>,
        install: impl FnOnce(&str, Login) -> Result<T, String>,
    ) -> Result<T, String> {
        let digest = self.digest.take().ok_or(REFUSED)?;
        let now = self.agent.now_unix();
        if live != Some(self.login)
            || now < self.issued
            || now - self.issued > 30
            || snapshot.len() > 1_048_552
            || crypto::mac::blake3_hash(snapshot) != digest
        {
            return Err(REFUSED.into());
        }
        let block = &snapshot[snapshot.len() - self.identity_len..];
        let user = self.agent.verify_transfer(block, &self.login, &self.peer, now)?;
        install(&user, self.login)
    }
}

pub struct Resident {
    role: SegmentRole,
    name: String,
    group: &'static str,
    secret: Secret,
    psk: Secret,
    credential: Vec<u8>,
    gateway: [u8; 32],
    pin: RootPin,
    floor: u16,
    receipt: PathBuf,
    expected: [u8; RECEIPT_LEN],
    checkpoint: Checkpoint,
    list: CrlState,
    crl: Vec<u8>,
    signature: Vec<u8>,
    users: Vec<u8>,
    policy: Vec<u8>,
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    File::open(path)
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut out))
        .map_err(|_| REFUSED)?;
    if out.is_empty() || out.len() > limit {
        return Err(REFUSED.into());
    }
    Ok(out)
}

fn now() -> Result<u64, String> {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).map_err(|_| REFUSED.into())
}

impl Resident {
    /// The launcher provides exactly one static key and PSK on a private, single-use pipe.
    pub fn load(config: &Path, mut input: impl Read) -> Result<Self, String> {
        let spec = read(config, 4096)?;
        let spec = std::str::from_utf8(&spec).map_err(|_| REFUSED)?;
        let words = spec.split_whitespace().collect::<Vec<_>>();
        let [name, role, service, domain, floor, base, receipt, witness, node] = words.as_slice()
        else {
            return Err(REFUSED.into());
        };
        if !(1..=64).contains(&name.len())
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        {
            return Err(REFUSED.into());
        }
        let role = match *role {
            "client" => SegmentRole::Client,
            "server" => SegmentRole::Server,
            _ => return Err(REFUSED.into()),
        };
        let group = match *service {
            "cpu" => "cpu_access",
            "import" => "import",
            "migration" => "migrate",
            _ => return Err(REFUSED.into()),
        };
        let base = Path::new(base);
        let receipt = PathBuf::from(receipt);
        if !base.is_absolute()
            || !receipt.is_absolute()
            || !Path::new(witness).is_absolute()
            || !Path::new(node).is_absolute()
        {
            return Err(REFUSED.into());
        }
        let public: [u8; 32] = read(Path::new(witness), 32)?.try_into().map_err(|_| REFUSED)?;
        let expected: [u8; RECEIPT_LEN] =
            read(&receipt, RECEIPT_LEN)?.try_into().map_err(|_| REFUSED)?;
        let checkpoint = verify_receipt(&expected, &public).map_err(|_| REFUSED)?;
        let pin = checkpoint.crl.signer;
        let floor = floor.parse::<u16>().map_err(|_| REFUSED)?;
        if floor == 0
            || floor > checkpoint.crl.fields.current_epoch
            || pin.domain != Domain::from_name(domain)
        {
            return Err(REFUSED.into());
        }
        let crl = read(&base.join("current.crl"), MAX_CRL_LEN)?;
        let list = CrlState::restore(
            VerifiedCrl::verify(&crl, &pin, checkpoint.crl.published_unix).map_err(|_| REFUSED)?,
        );
        let stamp = now()?;
        let fresh = list.fresh(stamp).map_err(|_| REFUSED)?;
        let node_bytes = read(&base.join("node.cred"), MAX_CREDENTIAL_LEN)?;
        if read(Path::new(node), 32)? != crypto::mac::blake3_hash(&node_bytes) {
            return Err(REFUSED.into());
        }
        let node = ParsedCredential::from_bytes(&node_bytes).map_err(|_| REFUSED)?;
        let gateway = node.leaf().fields.static_x25519_pub;
        if node.leaf().fields.subject != Subject::Node {
            return Err(REFUSED.into());
        }
        node.verify(&pin, &gateway, fresh.fields().current_epoch, &fresh).map_err(|_| REFUSED)?;
        let credential = match role {
            SegmentRole::Client => read(&base.join("user.cred"), MAX_CREDENTIAL_LEN)?,
            SegmentRole::Server => node_bytes,
        };
        let mut secret = Secret::new([0; 32]);
        let mut psk = Secret::new([0; 32]);
        input.read_exact(&mut *secret).map_err(|_| REFUSED)?;
        input.read_exact(&mut *psk).map_err(|_| REFUSED)?;
        if input.read(&mut [0]).map_err(|_| REFUSED)? != 0 || *secret == [0; 32] || *psk == [0; 32]
        {
            return Err(REFUSED.into());
        }
        let own = ParsedCredential::from_bytes(&credential).map_err(|_| REFUSED)?;
        if role == SegmentRole::Client && !matches!(own.leaf().fields.subject, Subject::User(_)) {
            return Err(REFUSED.into());
        }
        own.verify(&pin, &X25519.pubkey_from_secret(&secret), fresh.fields().current_epoch, &fresh)
            .map_err(|_| REFUSED)?;
        let profile = Self {
            role,
            name: (*name).to_owned(),
            group,
            secret,
            psk,
            credential,
            gateway,
            pin,
            floor,
            receipt,
            expected,
            checkpoint,
            list,
            crl,
            signature: read(&base.join("users.sig"), directory::HEADER_LEN)?,
            users: read(&base.join("users"), directory::MAX_BODY)?,
            policy: read(&base.join("policy"), LIMITS.image_bytes)?,
        };
        profile.verified(stamp).map_err(|_| REFUSED)?;
        Ok(profile)
    }

    fn verified(&self, now: u64) -> Result<Authorized<'_>, Error> {
        Authorized::verify(
            std::slice::from_ref(&self.pin),
            LIMITS,
            self.checkpoint,
            Pair { signature: &self.signature, users: &self.users, policy: &self.policy },
            Publication { crl: &self.crl, published_unix: self.checkpoint.crl.published_unix },
            now,
        )
        .map_err(|_| Error::Denied)
    }

    fn local(&self) -> noise_ik::Local<'_> {
        noise_ik::Local {
            secret: &self.secret,
            psk: &self.psk,
            credential: &self.credential,
            trust: noise_ik::Trust { pin: &self.pin, crl: &self.list, epoch_floor: self.floor },
        }
    }

    pub fn matches(&self, role: SegmentRole, name: &str) -> bool {
        self.role == role && self.name == name
    }

    pub(crate) fn is_migration(&self) -> bool {
        self.group == "migrate"
    }

    pub fn current(&self) -> bool {
        self.list.fresh(self.now_unix()).is_ok()
    }

    fn verify_transfer(
        &self,
        block: &[u8],
        live: &Login,
        peer: &[u8; 32],
        now: u64,
    ) -> Result<String, String> {
        if self.role != SegmentRole::Server || !self.is_migration() {
            return Err(REFUSED.into());
        }
        let view = self.verified(now).map_err(|_| REFUSED)?;
        view.with_current(self.checkpoint, now, |current| {
            let groups =
                current.verify_login(block, live, peer, self.floor).map_err(|_| REFUSED)?;
            if !groups.allows_named(self.pin.domain, self.group)
                || !groups.allows_named(self.pin.domain, "cpu_access")
            {
                return Err(REFUSED.into());
            }
            Ok(groups.user_name().to_owned())
        })
        .map_err(|_| REFUSED)?
    }

    pub fn grant_transfer(
        &self,
        snapshot: &[u8],
        live: Login,
        peer: [u8; 32],
    ) -> Result<DestinationGrant<'_>, String> {
        if !(64..=1_048_552).contains(&snapshot.len())
            || &snapshot[..8] != b"R9PSNAP\0"
            || snapshot[8..10] != [0, 0]
            || snapshot[48..64] != [0; 16]
        {
            return Err(REFUSED.into());
        }
        let word = |at| u32::from_le_bytes(snapshot[at..at + 4].try_into().unwrap());
        let identity_len = word(44) as usize;
        let at = snapshot.len().checked_sub(identity_len).filter(|n| *n >= 64).ok_or(REFUSED)?;
        let declared = 64 + u64::from(word(28)) + 64 * u64::from(word(36)) + u64::from(word(32));
        if identity_len < 128
            || identity_len > 197_264
            || declared != at as u64
            || word(16) == 0
            || word(12) & !3 != 0
            || snapshot[22..28] != [0; 6]
            || !matches!(u16::from_le_bytes(snapshot[10..12].try_into().unwrap()), 1 | 2)
            || !(1..=256).contains(&u16::from_le_bytes(snapshot[20..22].try_into().unwrap()))
            || word(28) % 8 != 0
            || word(32) % 8 != 0
            || word(36) > 4096
            || word(40) > 8192
            || word(28) == 0
        {
            return Err(REFUSED.into());
        }
        let issued = self.now_unix();
        self.verify_transfer(&snapshot[at..], &live, &peer, issued)?;
        Ok(DestinationGrant {
            agent: self,
            login: live,
            peer,
            issued,
            digest: Some(crypto::mac::blake3_hash(snapshot)),
            identity_len,
        })
    }

    /// Use the local verified client key and the witnessed CPU policy for a login.
    pub fn login_block(
        &self,
        sid: crypto::identity::login::SessionId,
    ) -> Result<(String, Vec<u8>), String> {
        if self.role != SegmentRole::Client || self.group != "cpu_access" {
            return Err(REFUSED.into());
        }
        let now = self.now_unix();
        let credential = ParsedCredential::from_bytes(&self.credential).map_err(|_| REFUSED)?;
        let key = X25519.pubkey_from_secret(&self.secret);
        let view = self.verified(now).map_err(|_| REFUSED)?;
        view.with_current(self.checkpoint, now, |current| {
            let groups =
                current.resolve_local(&credential, &key, self.floor).map_err(|_| REFUSED)?;
            let (domain, effective) = groups.effective();
            let user = groups.user_name();
            if !groups.allows_named(domain, self.group)
                || matches!(user, "" | "none" | "root")
                || user.contains(['@', '/'])
            {
                return Err(REFUSED.into());
            }
            let block =
                crypto::identity::login::ParsedLogin::encode(&credential, sid, domain, effective)
                    .map_err(|_| REFUSED)?;
            Ok((user.to_owned(), block))
        })
        .map_err(|_| REFUSED)?
    }
}

impl Profile for Resident {
    fn now_unix(&self) -> u64 {
        if read(&self.receipt, RECEIPT_LEN).is_ok_and(|b| b == self.expected) {
            now().unwrap_or(u64::MAX)
        } else {
            u64::MAX
        }
    }
    fn local_node_id(&self) -> Result<[u8; 16], String> {
        let credential = ParsedCredential::from_bytes(&self.credential).map_err(|_| REFUSED)?;
        Ok(credential.leaf().fields.node_id().0)
    }

    fn client(&self) -> Option<Client<'_>> {
        (self.role == SegmentRole::Client).then(|| Client {
            local: self.local(),
            server_pin: self.gateway,
            policy_domain: self.pin.domain,
        })
    }
    fn server(&self) -> Option<Server<'_>> {
        if self.role != SegmentRole::Server {
            return None;
        }
        Some(Server {
            local: self.local(),
            foreign: None,
            policy: noise_ik::Policy {
                domain: self.pin.domain,
                sequence: self.checkpoint.pair?.policy_sequence,
                provider_slot: 0,
            },
        })
    }
    fn authorize<'a>(&self, request: Request<'a>) -> Result<Decision<'a>, Error> {
        let now = self.now_unix();
        self.verified(now)?
            .with_current(self.checkpoint, now, |view| {
                let peer = request.peer();
                let groups = view
                    .resolve_local(peer.parsed(), &peer.leaf().fields.static_x25519_pub, self.floor)
                    .map_err(|_| Error::Denied)?;
                if !groups.allows_named(self.pin.domain, self.group) {
                    return Err(Error::Denied);
                }
                request.allow(
                    groups.origin(),
                    groups.certificates(),
                    groups.provider_slot(),
                    groups.policy_sequence(),
                    groups.effective(),
                )
            })
            .map_err(|_| Error::Denied)?
    }
}
