//! The synthetic `/mnt/roads` 9P namespace.
//!
//! The tree follows `R9-ROADSSRV-01`: `claim` burns an invitation and
//! returns a canonical `R9ENROL\0` credential bundle, `pop` completes the
//! one-RTT `Noise_IKpsk2` proof and flips `PENDING_POP -> ACTIVE`, `crl` is
//! the current canonical `R9CRL\0\0\0` list, `status` reports the serial
//! lifecycle, `issue_pairwise` mints an unlinkable sub-certificate,
//! and `frost/...` drives the k-of-n ceremony (propose, round-1
//! commitment, frozen package, round-2 share, issued certificate).
//!
//! Authentication is the transport's job: the attach `uname` names the
//! session caller and is never trusted beyond this host-side namespace.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::identity::{GROUP_LIMITS, ParsedCredential, Uid};
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::mac::{Blake3, blake3_hash};
use ds::idset64::IdSet64;
use r9_9p::{DMDIR, Fid, Handler, ORDWR, OWRITE, Qid, Result, Stat, VolatilityClass};

use crate::pop_registry::{IssuedUserRecord, PopError, PopRegistry, SerialLifecycle};
use crate::signing::{AuthoritySigner, CeremonyStatus, SigningError};
use crate::types::{
    CLAIM_REQ_LEN, ClaimRequest, POP_LEN, PopProofRecord, UnsignedRoadsCert,
    encode_enroll_bundle,
};

const ROOT_PATH: u64 = 1;
const CLAIM_PATH: u64 = 2;
const POP_PATH: u64 = 3;
const CRL_PATH: u64 = 4;
const STATUS_PATH: u64 = 5;
const STATUS_INFO_PATH: u64 = 12;
const PAIRWISE_PATH: u64 = 6;
const FROST_PATH: u64 = 7;
const FROST_INFO_PATH: u64 = 8;
const FROST_OPERATORS_PATH: u64 = 9;
const FROST_PENDING_PATH: u64 = 10;
const FROST_PROPOSE_PATH: u64 = 11;
const PROPOSAL_QID_BASE: u64 = 0x1_0000_0000;

const ANON_NAME: &[u8] = b"none";
const PAIRWISE_REQUEST_LEN: usize = 40;

/// The authenticated session caller, from the attach `uname`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SessionIdentity {
    Anonymous,
    User { uid: Uid, serial: Option<u64> },
}

impl Default for SessionIdentity {
    fn default() -> Self {
        Self::Anonymous
    }
}

impl SessionIdentity {
    pub fn uid(self) -> Option<Uid> {
        match self {
            Self::Anonymous => None,
            Self::User { uid, .. } => Some(uid),
        }
    }

    pub fn serial(self) -> Option<u64> {
        match self {
            Self::Anonymous => None,
            Self::User { serial, .. } => serial,
        }
    }

    fn parse(raw: &[u8]) -> Self {
        if raw.is_empty() || raw == ANON_NAME || raw == b"anon" {
            return Self::Anonymous;
        }
        let text = match core::str::from_utf8(raw) {
            Ok(text) => text,
            Err(_) => return Self::Anonymous,
        };
        if let Some(rest) = text.strip_prefix("roads-master:") {
            let mut parts = rest.split(':');
            let uid = parts.next().and_then(|part| part.parse::<Uid>().ok());
            let serial = parts.next().and_then(|part| part.parse::<u64>().ok());
            if let (Some(uid), Some(serial)) = (uid, serial)
                && parts.next().is_none()
                && serial != 0
            {
                return Self::User { uid, serial: Some(serial) };
            }
            return Self::Anonymous;
        }
        if let Some(rest) = text.strip_prefix("roads:") {
            if let Ok(uid) = rest.parse::<Uid>() {
                return Self::User { uid, serial: None };
            }
            return Self::Anonymous;
        }
        match text.parse::<Uid>() {
            Ok(uid) => Self::User { uid, serial: None },
            Err(_) => Self::Anonymous,
        }
    }
}

/// Where a fid points.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Node {
    Root,
    Claim,
    Pop,
    Crl,
    Status,
    StatusInfo,
    StatusSerial(u64),
    IssuePairwise,
    Frost,
    FrostInfo,
    FrostOperators,
    FrostPending,
    FrostPropose,
    PendingReq([u8; 16]),
    PendingFile { req_id: [u8; 16], file: PendingFile },
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PendingFile {
    Manifest,
    Tbs,
    Round1Commit,
    Round2Package,
    Round2Share,
    Status,
    Cert,
}

/// A fid's namespace state: where it points and what this fid wrote.
#[derive(Clone, Debug, Default)]
pub struct Aux {
    pub node: Option<Node>,
    pub session: SessionIdentity,
    pub bundle: Option<Vec<u8>>,
    pub pairwise_cert: Option<Vec<u8>>,
}

impl Aux {
    fn new(session: SessionIdentity) -> Self {
        Self { node: Some(Node::Root), session, bundle: None, pairwise_cert: None }
    }

    fn node(&self) -> Result<&Node> {
        self.node.as_ref().ok_or_else(|| "unknown fid".to_string())
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ProposalKind {
    UserCert,
    GatewayCert,
}

struct Proposal {
    kind: ProposalKind,
    qid_base: u64,
    unsigned: UnsignedRoadsCert,
    created_ms: u64,
    cert: Option<Vec<u8>>,
}

/// The `/mnt/roads` server over one authority, registry and CRL.
pub struct RoadsVfs {
    authority: AuthoritySigner,
    registry: PopRegistry,
    crl: crate::crl_publisher::CrlPublisher,
    crl_bytes: Vec<u8>,
    epoch: u16,
    lifetime: u16,
    pop_window_ms: u64,
    edge_cert: ParsedCredential,
    proposals: BTreeMap<[u8; 16], Proposal>,
    next_proposal_qid: u64,
}

impl RoadsVfs {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        authority: AuthoritySigner,
        registry: PopRegistry,
        crl: crate::crl_publisher::CrlPublisher,
        epoch: u16,
        lifetime: u16,
        pop_window_ms: u64,
        edge_cert: ParsedCredential,
    ) -> Self {
        let mut vfs = Self {
            authority,
            registry,
            crl,
            crl_bytes: Vec::new(),
            epoch,
            lifetime,
            pop_window_ms,
            edge_cert,
            proposals: BTreeMap::new(),
            next_proposal_qid: 1,
        };
        let _ = vfs.refresh_crl();
        vfs
    }

    pub fn authority(&self) -> &AuthoritySigner {
        &self.authority
    }

    pub fn authority_mut(&mut self) -> &mut AuthoritySigner {
        &mut self.authority
    }

    pub fn registry(&self) -> &PopRegistry {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut PopRegistry {
        &mut self.registry
    }

    pub fn crl_publisher(&self) -> &crate::crl_publisher::CrlPublisher {
        &self.crl
    }

    pub fn crl_publisher_mut(&mut self) -> &mut crate::crl_publisher::CrlPublisher {
        &mut self.crl
    }

    pub fn current_crl(&self) -> &[u8] {
        &self.crl_bytes
    }

    /// Signs the current CRL state at the next sequence. Threshold mode
    /// leaves the previous image in place: a CRL is queued as a ceremony.
    pub fn refresh_crl(&mut self) -> Result<u64, SigningError> {
        match self.authority.sign_crl(&mut self.crl) {
            Ok(published) => {
                self.crl_bytes = published.bytes;
                Ok(published.crl_seq)
            }
            Err(SigningError::QuorumRequired) => Ok(self.crl.crl_seq),
            Err(error) => Err(error),
        }
    }

    pub fn revoke_serial(&mut self, serial: u64) -> bool {
        let changed = self.crl.revoke_serial(serial);
        if changed {
            let _ = self.refresh_crl();
        }
        changed
    }

    pub fn revoke_uid(&mut self, uid: Uid) -> bool {
        let changed = self.crl.revoke_uid(uid);
        if changed {
            let _ = self.refresh_crl();
        }
        changed
    }

    /// Revokes a master identity, every pairwise sub-serial it owns and the
    /// UID itself in one CRL update.
    pub fn revoke_master_uid(&mut self, master_uid: Uid) -> Vec<u64> {
        let serials = self.registry.revoke_master_uid(master_uid);
        for serial in &serials {
            self.crl.revoke_serial(*serial);
        }
        self.crl.revoke_uid(master_uid);
        let _ = self.refresh_crl();
        serials
    }

    /// Sweeps expired `PENDING_POP` serials into the CRL, never the UID.
    pub fn sweep_expired(&mut self, now_ms: u64) -> Vec<u64> {
        let expired = self.registry.sweep_expired_pending_pop(now_ms);
        if !expired.is_empty() {
            for serial in &expired {
                self.crl.revoke_serial(*serial);
            }
            let _ = self.refresh_crl();
        }
        expired
    }

    pub fn proposal_status(&self, req_id: [u8; 16]) -> Option<CeremonyStatus> {
        self.authority.threshold()?.status(req_id)
    }

    pub fn proposal_ids(&self) -> Vec<[u8; 16]> {
        self.proposals.keys().copied().collect()
    }

    fn maintain(&mut self, now_ms: u64) {
        let _ = self.sweep_expired(now_ms);
    }

    fn proposal(&self, req_id: &[u8; 16]) -> Result<&Proposal> {
        self.proposals.get(req_id).ok_or_else(|| format!("proposal {} does not exist", hex(req_id)))
    }

    fn proposal_mut(&mut self, req_id: &[u8; 16]) -> Result<&mut Proposal> {
        self.proposals
            .get_mut(req_id)
            .ok_or_else(|| format!("proposal {} does not exist", hex(req_id)))
    }

    fn pending_file_node(&self, req_id: [u8; 16], file: PendingFile) -> Node {
        Node::PendingFile { req_id, file }
    }

    fn qid(&self, node: &Node) -> Qid {
        match node {
            Node::Root => Qid::new(Qid::QTDIR, 1, ROOT_PATH),
            Node::Claim => Qid::new(Qid::QTFILE, 1, CLAIM_PATH),
            Node::Pop => Qid::new(Qid::QTFILE, 1, POP_PATH),
            Node::Crl => Qid::new(Qid::QTFILE, 1 + self.crl_bytes.len() as u32, CRL_PATH),
            Node::Status => Qid::new(Qid::QTDIR, 1, STATUS_PATH),
            Node::StatusInfo => Qid::new(Qid::QTFILE, 1, STATUS_INFO_PATH),
            Node::StatusSerial(serial) => Qid::new(Qid::QTFILE, 1, status_serial_path(*serial)),
            Node::IssuePairwise => Qid::new(Qid::QTFILE, 1, PAIRWISE_PATH),
            Node::Frost => Qid::new(Qid::QTDIR, 1, FROST_PATH),
            Node::FrostInfo => Qid::new(Qid::QTFILE, 1, FROST_INFO_PATH),
            Node::FrostOperators => Qid::new(Qid::QTFILE, 1, FROST_OPERATORS_PATH),
            Node::FrostPending => Qid::new(Qid::QTDIR, 1, FROST_PENDING_PATH),
            Node::FrostPropose => Qid::new(Qid::QTFILE, 1, FROST_PROPOSE_PATH),
            Node::PendingReq(req_id) => {
                let base = self.proposals.get(req_id).map_or(PROPOSAL_QID_BASE, |p| p.qid_base);
                Qid::new(Qid::QTDIR, 1, base)
            }
            Node::PendingFile { req_id, file } => {
                let base = self.proposals.get(req_id).map_or(PROPOSAL_QID_BASE, |p| p.qid_base);
                Qid::new(Qid::QTFILE, 1, base + 1 + *file as u64)
            }
        }
    }

    fn stat_for(&self, node: &Node) -> Stat {
        let (name, mode, length): (Vec<u8>, u32, i64) = match node {
            Node::Root => (b"roads".to_vec(), DMDIR | 0o555, 0),
            Node::Claim => (b"claim".to_vec(), 0o666, CLAIM_REQ_LEN as i64),
            Node::Pop => (b"pop".to_vec(), 0o222, POP_LEN as i64),
            Node::Crl => (b"crl".to_vec(), 0o444, self.crl_bytes.len() as i64),
            Node::Status => (b"status".to_vec(), DMDIR | 0o555, 0),
            Node::StatusInfo => (b"info".to_vec(), 0o444, self.status_text().len() as i64),
            Node::StatusSerial(serial) => {
                let length = self
                    .registry
                    .record(*serial)
                    .map_or(0, |record| serial_status_text(*serial, record).len() as i64);
                (hex(&serial.to_le_bytes()).into_bytes(), 0o444, length)
            }
            Node::IssuePairwise => (b"issue_pairwise".to_vec(), 0o666, 0),
            Node::Frost => (b"frost".to_vec(), DMDIR | 0o555, 0),
            Node::FrostInfo => (b"info".to_vec(), 0o444, self.frost_info_text().len() as i64),
            Node::FrostOperators => {
                (b"operators".to_vec(), 0o444, self.frost_operators_text().len() as i64)
            }
            Node::FrostPending => (b"pending".to_vec(), DMDIR | 0o555, 0),
            Node::FrostPropose => (b"propose".to_vec(), 0o222, 0),
            Node::PendingReq(req_id) => (hex(req_id).into_bytes(), DMDIR | 0o555, 0),
            Node::PendingFile { file, .. } => {
                let (name, mode, length) = match file {
                    PendingFile::Manifest => (b"manifest".to_vec(), 0o444, 0),
                    PendingFile::Tbs => (b"tbs.bin".to_vec(), 0o444, 192),
                    PendingFile::Round1Commit => (b"round1_commit".to_vec(), 0o222, 66),
                    PendingFile::Round2Package => (b"round2_package".to_vec(), 0o444, 0),
                    PendingFile::Round2Share => (b"round2_share".to_vec(), 0o222, 34),
                    PendingFile::Status => (b"status".to_vec(), 0o444, 0),
                    PendingFile::Cert => (b"cert".to_vec(), 0o444, 0),
                };
                (name, mode, length)
            }
        };
        Stat {
            r#type: 0,
            dev: 0,
            qid: self.qid(node),
            mode,
            atime: 0,
            mtime: 0,
            length,
            name,
            uid: b"roads".to_vec(),
            gid: b"roads".to_vec(),
            muid: b"roads".to_vec(),
        }
    }

    fn read_node(&mut self, node: &Node, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let data: Vec<u8> = match node {
            Node::Root => self.list_stats(&[
                Node::Claim,
                Node::Pop,
                Node::Crl,
                Node::Status,
                Node::IssuePairwise,
                Node::Frost,
            ]),
            Node::Status => {
                let mut children = vec![Node::StatusInfo];
                for serial in self.registry.serials() {
                    children.push(Node::StatusSerial(serial));
                }
                self.list_stats(&children)
            }
            Node::Frost => self.list_stats(&[
                Node::FrostInfo,
                Node::FrostOperators,
                Node::FrostPending,
                Node::FrostPropose,
            ]),
            Node::FrostPending => {
                let children: Vec<Node> =
                    self.proposals.keys().copied().map(Node::PendingReq).collect();
                self.list_stats(&children)
            }
            Node::PendingReq(req_id) => self.list_stats(&[
                self.pending_file_node(*req_id, PendingFile::Manifest),
                self.pending_file_node(*req_id, PendingFile::Tbs),
                self.pending_file_node(*req_id, PendingFile::Round1Commit),
                self.pending_file_node(*req_id, PendingFile::Round2Package),
                self.pending_file_node(*req_id, PendingFile::Round2Share),
                self.pending_file_node(*req_id, PendingFile::Status),
                self.pending_file_node(*req_id, PendingFile::Cert),
            ]),
            Node::Claim => Vec::new(),
            Node::Pop => Vec::new(),
            Node::Crl => self.crl_bytes.clone(),
            Node::IssuePairwise => Vec::new(),
            Node::FrostInfo => self.frost_info_text().into_bytes(),
            Node::FrostOperators => self.frost_operators_text().into_bytes(),
            Node::FrostPropose => Vec::new(),
            Node::StatusInfo => self.status_text().into_bytes(),
            Node::StatusSerial(serial) => {
                let record = self
                    .registry
                    .record(*serial)
                    .ok_or_else(|| format!("serial {serial} is not staged"))?;
                serial_status_text(*serial, record).into_bytes()
            }
            Node::PendingFile { req_id, file } => self.read_pending(*req_id, *file)?,
        };
        slice_read(&data, offset, buf)
    }

    fn read_pending(&mut self, req_id: [u8; 16], file: PendingFile) -> Result<Vec<u8>> {
        let proposal = self.proposal(&req_id)?;
        let status = self.authority.threshold().and_then(|signer| signer.status(req_id));
        match file {
            PendingFile::Manifest => Ok(self.manifest_text(&req_id, proposal)),
            PendingFile::Tbs => {
                Ok(proposal.unsigned.to_tbs_bytes().map_err(|error| error.to_string())?.to_vec())
            }
            PendingFile::Round1Commit => Err("permission denied".into()),
            PendingFile::Round2Package => {
                let signer = self
                    .authority
                    .threshold()
                    .ok_or_else(|| "threshold mode is not active".to_string())?;
                Ok(signer
                    .export_round2_package(req_id)
                    .map_err(|error| error.to_string())?
                    .to_vec())
            }
            PendingFile::Round2Share => Err("permission denied".into()),
            PendingFile::Status => Ok(pending_status_text(&req_id, proposal, status).into_bytes()),
            PendingFile::Cert => proposal
                .cert
                .clone()
                .ok_or_else(|| "certificate is not issued yet".to_string()),
        }
    }

    fn list_stats(&self, nodes: &[Node]) -> Vec<u8> {
        let mut out = Vec::new();
        for node in nodes {
            let stat = self.stat_for(node);
            let Some(size) = stat.encoded_size() else {
                continue;
            };
            let start = out.len();
            out.resize(start + size, 0);
            if stat.encode_into(&mut out[start..]).is_none() {
                out.truncate(start);
                break;
            }
        }
        out
    }

    fn frost_info_text(&self) -> String {
        let Some(signer) = self.authority.threshold() else {
            return format!(
                "mode={}\ndomain={}\nca_kid={}\nca_pub={}\n",
                self.authority.mode(),
                self.authority.roads_domain(),
                self.authority.ca_kid(),
                hex(&self.authority.ca_pub())
            );
        };
        format!(
            "mode=frost\nthreshold={}\nparticipants={}\ndomain={}\nca_kid={}\nca_pub={}\n",
            signer.threshold(),
            signer.participants(),
            signer.roads_domain,
            signer.ca_kid,
            hex(&signer.ca_pub())
        )
    }

    fn frost_operators_text(&self) -> String {
        let Some(signer) = self.authority.threshold() else {
            return "mode=single\n".to_owned();
        };
        let mut out = String::new();
        for (uid, binding) in signer.operators() {
            out.push_str(&format!(
                "operator={} uid={} domain={}\n",
                binding.operator_id, uid, binding.partner_domain
            ));
        }
        out
    }

    fn status_text(&self) -> String {
        let active = self
            .registry
            .serials()
            .filter(|serial| {
                self.registry
                    .record(*serial)
                    .is_some_and(|record| record.state == SerialLifecycle::Active)
            })
            .count();
        let mut out = format!(
            "mode={}\ndomain={}\nca_kid={}\nepoch={}\ncrl_seq={}\npending_pop={}\nactive={}\ntickets={}\nserials={}\n",
            self.authority.mode(),
            self.authority.roads_domain(),
            self.authority.ca_kid(),
            self.epoch,
            self.crl.crl_seq,
            self.registry.pending_count(),
            active,
            self.registry.ticket_count(),
            self.registry.serials().count(),
        );
        if let Some(signer) = self.authority.threshold() {
            out.push_str(&format!(
                "threshold={}\nparticipants={}\npending_proposals={}\n",
                signer.threshold(),
                signer.participants(),
                self.proposals.len()
            ));
        }
        out
    }

    fn manifest_text(&self, req_id: &[u8; 16], proposal: &Proposal) -> Vec<u8> {
        let unsigned = &proposal.unsigned;
        format!(
            "req={}\nkind={:?}\nserial={}\nuid={:?}\ngroups={}\ndomain_hash={}\nvalid_from={}\nexpires={}\n",
            hex(req_id),
            proposal.kind,
            unsigned.serial_id(),
            unsigned.principal_uid(),
            unsigned.groups.len(),
            hex(&unsigned.roads_domain_hash()),
            unsigned.fields.valid_from,
            unsigned.fields.expires,
        )
        .into_bytes()
    }

    fn submit_pending_file(
        &mut self,
        req_id: [u8; 16],
        file: PendingFile,
        data: &[u8],
        session: SessionIdentity,
        now_ms: u64,
    ) -> Result<()> {
        match file {
            PendingFile::Round1Commit => {
                let signer = self
                    .authority
                    .threshold_mut()
                    .ok_or_else(|| "threshold mode is not active".to_string())?;
                let uid = session.uid().ok_or_else(|| "permission denied".to_string())?;
                signer
                    .submit_frost_round1(uid, req_id, data)
                    .map_err(|error| error.to_string())?;
                Ok(())
            }
            PendingFile::Round2Share => {
                let signature = {
                    let signer = self
                        .authority
                        .threshold_mut()
                        .ok_or_else(|| "threshold mode is not active".to_string())?;
                    let uid = session.uid().ok_or_else(|| "permission denied".to_string())?;
                    signer
                        .submit_frost_round2(uid, req_id, data)
                        .map_err(|error| error.to_string())?
                };
                if signature.is_some() {
                    let cred = self
                        .authority
                        .threshold_mut()
                        .ok_or_else(|| "threshold mode is not active".to_string())?
                        .finish_mesh_cert(req_id)
                        .map_err(|error| error.to_string())?;
                    let bytes = cred.to_bytes().map_err(|_| "invalid credential".to_string())?;
                    let proposal = self.proposal_mut(&req_id)?;
                    proposal.cert = Some(bytes.clone());
                    if proposal.kind == ProposalKind::UserCert {
                        let unsigned = proposal.unsigned.clone();
                        let Some(master_uid) = unsigned.principal_uid() else {
                            return Err("user proposal lacks a UID".into());
                        };
                        let record = IssuedUserRecord {
                            serial_id: unsigned.serial_id(),
                            master_roads_uid: master_uid,
                            is_pairwise: false,
                            expected_x25519_pub: unsigned.fields.static_x25519_pub,
                            groups: unsigned.groups.clone(),
                            domain_hash: unsigned.fields.reference.domain.0,
                            issuer_id: unsigned.fields.reference.issuer_id,
                            signed_credential_bytes: bytes,
                            pop_deadline_ms: now_ms.saturating_add(self.pop_window_ms),
                            state: SerialLifecycle::PendingPop,
                        };
                        self.registry.stage_issued(record).map_err(pop_to_string)?;
                    }
                }
                Ok(())
            }
            _ => Err("permission denied".into()),
        }
    }

    fn propose(&mut self, data: &[u8], session: SessionIdentity, now_ms: u64) -> Result<[u8; 16]> {
        // Layout: kind:u8, serial:u64, uid:u64, domain[16], static_x25519[32],
        // beacon_signing_pub[32], valid_from:u16, expires:u16, groups frame.
        const FIXED: usize = 1 + 8 + 8 + 16 + 32 + 32 + 2 + 2;
        if data.len() < FIXED + 32 {
            return Err(format!("proposal must be at least {} bytes", FIXED + 32));
        }
        let Some(session_uid) = session.uid() else {
            return Err("principal is not a bound partner operator".into());
        };
        let Some(threshold) = self.authority.threshold() else {
            return Err("frost proposals require threshold mode".into());
        };
        if threshold.operator(session_uid).is_none() {
            return Err(format!("principal {session_uid} is not a bound partner operator"));
        }
        let kind = match data[0] {
            1 => ProposalKind::UserCert,
            2 => ProposalKind::GatewayCert,
            _ => return Err("unknown proposal kind".into()),
        };
        let serial = u64::from_le_bytes(data[1..9].try_into().unwrap());
        if serial == 0 {
            return Err("proposal serial must be non-zero".into());
        }
        if self.registry.record(serial).is_some()
            || self.crl.is_serial_revoked(serial)
            || self.proposals.values().any(|p| p.unsigned.serial_id() == serial)
        {
            return Err(format!("serial {serial} is already issued, pending, or revoked"));
        }
        let raw_uid = u64::from_le_bytes(data[9..17].try_into().unwrap());
        let domain_hash: [u8; 16] = data[17..33].try_into().unwrap();
        let pubkey: [u8; 32] = data[33..65].try_into().unwrap();
        let beacon_pub: [u8; 32] = data[65..97].try_into().unwrap();
        let valid_from = u16::from_le_bytes([data[97], data[98]]);
        let expires = u16::from_le_bytes([data[99], data[100]]);
        let groups = IdSet64::decode_exact(&data[FIXED..], GROUP_LIMITS)
            .map_err(|_| "invalid proposal group set".to_string())?;
        if domain_hash != self.authority.roads_hash() {
            return Err("proposal domain hash is not this authority's".into());
        }
        let unsigned = match kind {
            ProposalKind::UserCert => {
                let uid = Uid::new(raw_uid).map_err(|_| "user proposal needs a non-zero UID")?;
                UnsignedRoadsCert::new_user(
                    self.authority.ca_kid(),
                    valid_from,
                    expires,
                    serial,
                    uid,
                    groups,
                    domain_hash,
                    pubkey,
                    beacon_pub,
                )
                .map_err(|error| error.to_string())?
            }
            ProposalKind::GatewayCert => {
                if raw_uid != 0 {
                    return Err("gateway proposal must carry uid=0".into());
                }
                UnsignedRoadsCert::new_domain_gateway(
                    self.authority.ca_kid(),
                    valid_from,
                    expires,
                    serial,
                    domain_hash,
                    pubkey,
                    beacon_pub,
                )
                .map_err(|error| error.to_string())?
            }
        };
        let mut_hash = blake3_hash(&[b"r9 roads proposal", data].concat());
        let mut req_id = [0u8; 16];
        req_id.copy_from_slice(&mut_hash[..16]);
        if self.proposals.contains_key(&req_id) {
            return Err(format!("proposal {} already exists", hex(&req_id)));
        }
        let signer = self
            .authority
            .threshold_mut()
            .ok_or_else(|| "threshold mode is not active".to_string())?;
        signer.begin_mesh_cert(req_id, unsigned.clone()).map_err(|error| error.to_string())?;
        let qid_base = PROPOSAL_QID_BASE + self.next_proposal_qid;
        self.next_proposal_qid = self.next_proposal_qid.saturating_add(16);
        self.proposals
            .insert(req_id, Proposal { kind, qid_base, unsigned, created_ms: now_ms, cert: None });
        Ok(req_id)
    }

    fn issue_pairwise(
        &mut self,
        data: &[u8],
        session: SessionIdentity,
        now_ms: u64,
    ) -> Result<Vec<u8>> {
        if data.len() != PAIRWISE_REQUEST_LEN {
            return Err(format!("pairwise request must be exactly {PAIRWISE_REQUEST_LEN} bytes"));
        }
        let caller_serial = u64::from_le_bytes(data[0..8].try_into().unwrap());
        let Some(master_uid) = session.uid() else {
            return Err("pairwise requester is not an authenticated master identity".into());
        };
        if session.serial() != Some(caller_serial) {
            return Err("pairwise requester is not an authenticated master identity".into());
        }
        let groups = self
            .registry
            .validate_pairwise_requester(master_uid, caller_serial)
            .map_err(pop_to_string)?;
        let mut pairwise_pub = [0u8; 32];
        pairwise_pub.copy_from_slice(&data[8..40]);
        if pairwise_pub == [0u8; 32] {
            return Err("pairwise X25519 public key must be non-zero".into());
        }
        let serial = self.registry.alloc_serial().map_err(pop_to_string)?;
        let domain_hash = self.authority.roads_hash();
        let beacon_pub = derived_beacon_pub("pairwise", domain_hash, serial, &pairwise_pub);
        let unsigned = UnsignedRoadsCert::new_pairwise(
            self.authority.ca_kid(),
            self.epoch,
            self.epoch.saturating_add(self.lifetime),
            serial,
            groups.clone(),
            domain_hash,
            pairwise_pub,
            beacon_pub,
        )
        .map_err(|error| error.to_string())?;
        let cred = self.authority.sign_user_cert(&unsigned).map_err(|error| error.to_string())?;
        let bytes = cred.to_bytes().map_err(|_| "invalid credential".to_string())?;
        let record = IssuedUserRecord {
            serial_id: serial,
            master_roads_uid: master_uid,
            is_pairwise: true,
            expected_x25519_pub: pairwise_pub,
            groups,
            domain_hash,
            issuer_id: unsigned.fields.reference.issuer_id,
            signed_credential_bytes: bytes.clone(),
            pop_deadline_ms: now_ms.saturating_add(self.pop_window_ms),
            state: SerialLifecycle::PendingPop,
        };
        self.registry.stage_issued(record).map_err(pop_to_string)?;
        Ok(bytes)
    }

    fn claim(&mut self, data: &[u8], now_ms: u64) -> Result<Vec<u8>> {
        if self.authority.single().is_none() {
            return Err("threshold authority requires a co-signed proposal".into());
        }
        let claim = ClaimRequest::from_bytes(data).map_err(|error| error.to_string())?;
        let mut applicant_pub = [0u8; 32];
        applicant_pub.copy_from_slice(&claim.claim_body[0..32]);
        if applicant_pub == [0u8; 32] {
            return Err("applicant X25519 public key must be non-zero".into());
        }
        let ticket = self.registry.claim_authenticated(&claim, now_ms).map_err(pop_to_string)?;
        let serial = self.registry.alloc_serial().map_err(pop_to_string)?;
        let domain_hash = self.authority.roads_hash();
        let beacon_pub = derived_beacon_pub("user", domain_hash, serial, &applicant_pub);
        let unsigned = UnsignedRoadsCert::new_user(
            self.authority.ca_kid(),
            self.epoch,
            self.epoch.saturating_add(self.lifetime),
            serial,
            ticket.assigned_roads_uid,
            ticket.granted_groups.clone(),
            domain_hash,
            applicant_pub,
            beacon_pub,
        )
        .map_err(|error| error.to_string())?;
        let cred = self.authority.sign_user_cert(&unsigned).map_err(|error| error.to_string())?;
        let cred_bytes = cred.to_bytes().map_err(|_| "invalid credential".to_string())?;
        let record = IssuedUserRecord {
            serial_id: serial,
            master_roads_uid: ticket.assigned_roads_uid,
            is_pairwise: false,
            expected_x25519_pub: applicant_pub,
            groups: ticket.granted_groups,
            domain_hash,
            issuer_id: unsigned.fields.reference.issuer_id,
            signed_credential_bytes: cred_bytes,
            pop_deadline_ms: now_ms.saturating_add(self.pop_window_ms),
            state: SerialLifecycle::PendingPop,
        };
        self.registry.stage_issued(record).map_err(pop_to_string)?;
        let pop_ttl_secs =
            u16::try_from((self.pop_window_ms / 1000).max(1)).unwrap_or(u16::MAX);
        encode_enroll_bundle(
            &self.authority.root_pin(),
            self.epoch,
            pop_ttl_secs,
            &cred,
            &self.edge_cert,
        )
        .map_err(|error| error.to_string())
    }

}

fn pop_to_string(error: PopError) -> String {
    error.to_string()
}

fn slice_read(data: &[u8], offset: i64, buf: &mut [u8]) -> Result<usize> {
    let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
    if offset > data.len() {
        return Err("bad offset".into());
    }
    let n = (data.len() - offset).min(buf.len());
    buf[..n].copy_from_slice(&data[offset..offset + n]);
    Ok(n)
}

fn status_serial_path(serial: u64) -> u64 {
    0x4000_0000_0000_0000 | serial
}

fn serial_status_text(serial: u64, record: &IssuedUserRecord) -> String {
    format!(
        "serial={}\nuid={}\npairwise={}\nstate={}\ngroups={}\npop_deadline_ms={}\n",
        serial,
        record.master_roads_uid,
        record.is_pairwise,
        match record.state {
            SerialLifecycle::PendingPop => "PENDING_POP",
            SerialLifecycle::Active => "ACTIVE",
            SerialLifecycle::ExpiredSquatted => "EXPIRED_SQUATTED",
            SerialLifecycle::Revoked => "REVOKED",
        },
        record.groups.len(),
        record.pop_deadline_ms,
    )
}

fn derived_beacon_pub(tag: &str, domain_hash: [u8; 16], serial: u64, x25519_pub: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Blake3::new();
    hasher.update(b"r9 roads beacon signing key\0");
    hasher.update(tag.as_bytes());
    hasher.update(&domain_hash);
    hasher.update(&serial.to_le_bytes());
    hasher.update(x25519_pub);
    let seed = hasher.finalize();
    DalekEd25519.pubkey_from_seed(&seed)
}

fn pending_status_text(
    req_id: &[u8; 16],
    proposal: &Proposal,
    status: Option<CeremonyStatus>,
) -> String {
    let (phase, commitments, shares, threshold, culprit) = match status {
        Some(status) => (
            status.phase.as_str().to_owned(),
            status.commitments,
            status.shares,
            status.threshold,
            status.culprit,
        ),
        None => ("MISSING".to_owned(), 0, 0, 0, None),
    };
    let issued = if proposal.cert.is_some() { "ISSUED_PENDING_POP" } else { phase.as_str() };
    format!(
        "req={}\nkind={:?}\nphase={}\nissued={}\ncommitments={}\nshares={}\nthreshold={}\nculprit={}\ncreated_ms={}\n",
        hex(req_id),
        proposal.kind,
        phase,
        issued,
        commitments,
        shares,
        threshold,
        culprit.map_or("none".to_owned(), |id| id.to_string()),
        proposal.created_ms,
    )
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn parse_hex_16(text: &[u8]) -> Option<[u8; 16]> {
    if text.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (index, chunk) in text.chunks_exact(2).enumerate() {
        let pair = core::str::from_utf8(chunk).ok()?;
        out[index] = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}



fn parse_hex_serial(text: &[u8]) -> Option<u64> {
    if text.len() != 16 {
        return None;
    }
    let mut bytes = [0u8; 8];
    for (index, chunk) in text.chunks_exact(2).enumerate() {
        let pair = core::str::from_utf8(chunk).ok()?;
        bytes[index] = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(u64::from_le_bytes(bytes))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

impl Handler for RoadsVfs {
    type Aux = Aux;

    fn name(&self) -> &str {
        "roadssrv"
    }

    fn attach(&mut self, fid: &mut Fid<Aux>, uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        fid.aux = Some(Aux::new(SessionIdentity::parse(uname)));
        Ok(self.qid(&Node::Root))
    }

    fn clone(&mut self, from: &Fid<Aux>, to: &mut Fid<Aux>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Aux>, name: &[u8]) -> Result<Qid> {
        let from = fid.aux.as_ref().ok_or("unknown fid")?.node()?.clone();
        let to = match (&from, name) {
            (Node::Root, b"claim") => Node::Claim,
            (Node::Root, b"pop") => Node::Pop,
            (Node::Root, b"crl") => Node::Crl,
            (Node::Root, b"status") => Node::Status,
            (Node::Root, b"issue_pairwise") => Node::IssuePairwise,
            (Node::Root, b"frost") => Node::Frost,
            (Node::Status, b"info") => Node::StatusInfo,
            (Node::Status, name) => {
                let serial = parse_hex_serial(name).ok_or("file does not exist")?;
                if self.registry.record(serial).is_none() {
                    return Err("file does not exist".into());
                }
                Node::StatusSerial(serial)
            }
            (Node::Frost, b"info") => Node::FrostInfo,
            (Node::Frost, b"operators") => Node::FrostOperators,
            (Node::Frost, b"pending") => Node::FrostPending,
            (Node::Frost, b"propose") => Node::FrostPropose,
            (Node::FrostPending, name) => {
                let req_id = parse_hex_16(name).ok_or("file does not exist")?;
                if !self.proposals.contains_key(&req_id) {
                    return Err("file does not exist".into());
                }
                Node::PendingReq(req_id)
            }
            (Node::PendingReq(req_id), name) => {
                let file = match name {
                    b"manifest" => PendingFile::Manifest,
                    b"tbs.bin" => PendingFile::Tbs,
                    b"round1_commit" => PendingFile::Round1Commit,
                    b"round2_package" => PendingFile::Round2Package,
                    b"round2_share" => PendingFile::Round2Share,
                    b"status" => PendingFile::Status,
                    b"cert" => PendingFile::Cert,
                    _ => return Err("file does not exist".into()),
                };
                Node::PendingFile { req_id: *req_id, file }
            }
            (_, b"..") => parent_node(&from).ok_or("file does not exist")?,
            _ => return Err("file does not exist".into()),
        };
        if let Some(aux) = fid.aux.as_mut() {
            aux.node = Some(to.clone());
            aux.bundle = None;
            aux.pairwise_cert = None;
        }
        Ok(self.qid(&to))
    }

    fn open(&mut self, fid: &mut Fid<Aux>, mode: u8) -> Result<(Qid, u32)> {
        let node = fid.aux.as_ref().ok_or("unknown fid")?.node()?.clone();
        if mode & r9_9p::OTRUNC != 0 || (mode & 3) == r9_9p::OEXEC {
            return Err("permission denied".into());
        }
        let wants_read = mode & 3 != OWRITE;
        let wants_write = mode & 3 == OWRITE || mode & 3 == ORDWR;
        let allowed = match &node {
            Node::Root | Node::Status | Node::Frost | Node::FrostPending | Node::PendingReq(_) => {
                wants_read && !wants_write
            }
            Node::Claim | Node::IssuePairwise => wants_read || wants_write,
            Node::Pop
            | Node::FrostPropose
            | Node::PendingFile { file: PendingFile::Round1Commit, .. }
            | Node::PendingFile { file: PendingFile::Round2Share, .. } => {
                wants_write && !wants_read
            }
            Node::Crl
            | Node::StatusInfo
            | Node::StatusSerial(_)
            | Node::FrostInfo
            | Node::FrostOperators
            | Node::PendingFile { file: PendingFile::Manifest, .. }
            | Node::PendingFile { file: PendingFile::Tbs, .. }
            | Node::PendingFile { file: PendingFile::Round2Package, .. }
            | Node::PendingFile { file: PendingFile::Status, .. }
            | Node::PendingFile { file: PendingFile::Cert, .. } => wants_read && !wants_write,
        };
        if !allowed {
            return Err("permission denied".into());
        }
        Ok((self.qid(&node), 0))
    }

    fn read(&mut self, fid: &mut Fid<Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let node = fid.aux.as_ref().ok_or("unknown fid")?.node()?.clone();
        if matches!(node, Node::Claim) {
            let bundle = fid.aux.as_ref().and_then(|aux| aux.bundle.clone()).unwrap_or_default();
            return slice_read(&bundle, offset, buf);
        }
        if matches!(node, Node::IssuePairwise) {
            let cert =
                fid.aux.as_ref().and_then(|aux| aux.pairwise_cert.clone()).unwrap_or_default();
            return slice_read(&cert, offset, buf);
        }
        if matches!(node, Node::Status | Node::StatusInfo) {
            self.maintain(now_ms());
        }
        self.read_node(&node, offset, buf)
    }

    fn write(&mut self, fid: &mut Fid<Aux>, offset: i64, data: &[u8]) -> Result<u32> {
        if offset != 0 {
            return Err("bad offset".into());
        }
        let (node, session) = {
            let aux = fid.aux.as_ref().ok_or("unknown fid")?;
            (aux.node()?.clone(), aux.session)
        };
        let now = now_ms();
        match node {
            Node::Claim => {
                if data.len() != CLAIM_REQ_LEN {
                    return Err(format!("claim request must be exactly {CLAIM_REQ_LEN} bytes"));
                }
                let bundle = self.claim(data, now)?;
                if let Some(aux) = fid.aux.as_mut() {
                    aux.bundle = Some(bundle);
                }
                self.maintain(now);
            }
            Node::Pop => {
                if data.len() != POP_LEN {
                    return Err(format!("pop record must be exactly {POP_LEN} bytes"));
                }
                let proof = PopProofRecord::from_bytes(data).map_err(|error| error.to_string())?;
                self.registry.verify_and_activate_pop(&proof, now).map_err(pop_to_string)?;
                self.maintain(now);
            }
            Node::IssuePairwise => {
                let cert = self.issue_pairwise(data, session, now)?;
                if let Some(aux) = fid.aux.as_mut() {
                    aux.pairwise_cert = Some(cert);
                }
            }
            Node::FrostPropose => {
                self.propose(data, session, now)?;
            }
            Node::PendingFile { req_id, file } => {
                self.submit_pending_file(req_id, file, data, session, now)?;
            }
            _ => return Err("permission denied".into()),
        }
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<Aux>) -> Result<Stat> {
        let node = fid.aux.as_ref().ok_or("unknown fid")?.node()?;
        Ok(self.stat_for(node))
    }

    fn remove(&mut self, _fid: &mut Fid<Aux>) -> Result<()> {
        Err("remove prohibited".into())
    }

    fn volatility(&self, fid: &Fid<Aux>) -> VolatilityClass {
        let Some(node) = fid.aux.as_ref().and_then(|aux| aux.node.as_ref()) else {
            return VolatilityClass::Volatile;
        };
        match node {
            Node::Crl => VolatilityClass::Leased,
            Node::FrostInfo | Node::FrostOperators => VolatilityClass::Immutable,
            Node::Root
            | Node::Claim
            | Node::Pop
            | Node::Status
            | Node::StatusInfo
            | Node::StatusSerial(_)
            | Node::IssuePairwise
            | Node::Frost
            | Node::FrostPending
            | Node::FrostPropose
            | Node::PendingReq(_)
            | Node::PendingFile { .. } => VolatilityClass::Volatile,
        }
    }
}

fn parent_node(node: &Node) -> Option<Node> {
    Some(match node {
        Node::Root => return None,
        Node::Claim | Node::Pop | Node::Crl | Node::Status | Node::IssuePairwise | Node::Frost => {
            Node::Root
        }
        Node::StatusInfo | Node::StatusSerial(_) => Node::Status,
        Node::FrostInfo | Node::FrostOperators | Node::FrostPending | Node::FrostPropose => {
            Node::Frost
        }
        Node::PendingReq(_) => Node::FrostPending,
        Node::PendingFile { req_id, .. } => Node::PendingReq(*req_id),
    })
}
