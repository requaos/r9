//! Authenticated bounded domstate service API, leader redirect and discovery state.

use std::string::String;

use crate::membership::{Endpoint, StaticConfig};
use crate::raft::{ProposalOutcome, RaftError, RaftNode, Role};
use crate::storage::{ConsensusStore, DurableBlockDevice};
use crate::transport::{Clock, Transport};
use crate::{Id, Hash};

use r9_domstate::record::{
    ReplyStatus, ServiceCommand, ServiceReply, ServiceRequest, MAX_SERVICE_REPLY_BYTES,
};
use crate::state::DomstateState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceAction {
    Read,
    Write,
    Delegate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthenticatedCaller {
    pub noise_session: bool,
    pub node_credential_verified: bool,
    pub crl_fresh: bool,
    pub publication_current: bool,
    pub scope: String,
    pub action: ServiceAction,
    /// Full user principal uid authenticated by the caller's credential.
    pub principal_uid: Option<u64>,
    /// Node identity/incarnation presenting the migration request (must be the
    /// destination `migd` bound by the ticket).
    pub initiator_node_id: Option<Id>,
    pub initiator_incarnation: Option<u64>,
    pub source_credential_verified: bool,
    pub destination_credential_verified: bool,
    pub caller_context_digest: Option<Hash>,
}

impl AuthenticatedCaller {
    pub fn valid_for(&self, domain: &Id, cluster_id: &Id, action: ServiceAction) -> bool {
        if !self.noise_session
            || !self.node_credential_verified
            || !self.crl_fresh
            || !self.publication_current
        {
            return false;
        }
        if self.action != action {
            return false;
        }
        self.scope == expected_scope(domain, cluster_id)
    }
}

pub fn expected_scope(domain: &Id, cluster_id: &Id) -> String {
    fn hex(bytes: &[u8]) -> String {
        const H: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            out.push(H[(b >> 4) as usize] as char);
            out.push(H[(b & 15) as usize] as char);
        }
        out
    }
    let mut out = String::from("svc://domstate/");
    out.push_str(&hex(domain));
    out.push('/');
    out.push_str(&hex(cluster_id));
    out
}

#[derive(Clone, Debug)]
pub struct DiscoveryState {
    pub config_digest: Hash,
    pub voters: [Id; 3],
    pub endpoints: [Endpoint; 3],
    pub last_hint_endpoints: Option<[Endpoint; 3]>,
    pub beacon_health: bool,
    pub outage_count: u64,
}

impl DiscoveryState {
    pub fn from_config(config: &StaticConfig) -> Self {
        Self {
            config_digest: config.config_digest,
            voters: config.voters,
            endpoints: config.endpoints,
            last_hint_endpoints: None,
            beacon_health: true,
            outage_count: 0,
        }
    }

    pub fn note_beacon(&mut self, config_digest: Hash, endpoints: [Endpoint; 3]) -> bool {
        if config_digest != self.config_digest {
            return false;
        }
        self.last_hint_endpoints = Some(endpoints);
        self.beacon_health = true;
        false
    }

    pub fn discovery_outage(&mut self) {
        self.beacon_health = false;
        self.outage_count = self.outage_count.saturating_add(1);
    }

    pub fn resolve_endpoints(&self) -> [Endpoint; 3] {
        // Discovery supplies hints only; membership endpoints survive any outage.
        self.endpoints
    }

    pub fn leader_endpoint(&self, leader: Id) -> Option<u16> {
        self.voters.iter().position(|voter| *voter == leader).map(|idx| idx as u16)
    }
}

pub enum ApiResult {
    Reply(ServiceReply),
    Pending { index: u64 },
}

pub struct DomstateService<D: DurableBlockDevice> {
    pub node: RaftNode<D, DomstateState>,
    pub discovery: DiscoveryState,
    pub domain: Id,
    pub cluster_id: Id,
}

impl<D: DurableBlockDevice> DomstateService<D> {
    pub fn open(
        store: ConsensusStore<D>,
        seed: u64,
        now_ns: u64,
    ) -> core::result::Result<Self, RaftError> {
        let config = store.config().clone();
        let machine = DomstateState::new(config.domain, config.cluster_id, config.config_digest);
        let node = RaftNode::open(store, machine, seed, now_ns)?;
        let discovery = DiscoveryState::from_config(&config);
        Ok(Self {
            node,
            discovery,
            domain: config.domain,
            cluster_id: config.cluster_id,
        })
    }

    pub fn config(&self) -> &StaticConfig {
        self.node.store().config()
    }

    pub fn step_with_clock<C: Clock>(
        &mut self,
        clock: &C,
        transport: &mut impl Transport,
    ) -> core::result::Result<(), RaftError> {
        self.node.tick_with_clock(clock, transport)
    }

    pub fn deliver(
        &mut self,
        message: &crate::transport::AuthenticatedMessage,
        now_ns: u64,
        transport: &mut impl Transport,
    ) -> core::result::Result<(), RaftError> {
        self.node.handle_message(now_ns, message, transport)
    }

    pub fn authorized(
        &self,
        caller: &AuthenticatedCaller,
        action: ServiceAction,
    ) -> bool {
        caller.valid_for(&self.domain, &self.cluster_id, action)
    }

    pub fn expected_scope(&self) -> String {
        expected_scope(&self.domain, &self.cluster_id)
    }

    fn migration_authorized(&self, caller: &AuthenticatedCaller, command: &ServiceCommand) -> bool {
        use r9_domstate::record::ServiceCommand as Command;
        if !caller.valid_for(&self.domain, &self.cluster_id, ServiceAction::Write)
            || caller.principal_uid.is_none_or(|uid| uid == 0)
            || !caller.source_credential_verified
            || !caller.destination_credential_verified
        {
            return false;
        }
        let loaded;
        let record = match command {
            Command::MigrationPrepare { record } => record,
            Command::MigrationCommit { migration_id, .. } => {
                let Some(record) = self.node.machine().migrations.get(migration_id) else {
                    return false;
                };
                loaded = record.clone();
                &loaded
            }
            Command::MigrationAbort { migration_id } => {
                let Some(record) = self.node.machine().migrations.get(migration_id) else {
                    return false;
                };
                loaded = record.clone();
                &loaded
            }
            _ => return false,
        };
        caller.initiator_node_id == Some(record.dst_node_id)
            && caller.initiator_incarnation == Some(record.dst_node_incarnation)
            && caller.caller_context_digest == Some(record.caller_context_digest)
    }

    pub fn handle_request(
        &mut self,
        caller: &AuthenticatedCaller,
        raw: &[u8],
        now_ns: u64,
        transport: &mut impl Transport,
    ) -> core::result::Result<ApiResult, RaftError> {
        let request = match ServiceRequest::decode(raw) {
            Ok(request) => request,
            Err(_) => {
                return Ok(ApiResult::Reply(error_reply(
                    [0u8; 16],
                    ReplyStatus::Invalid,
                    self.node.current_term(),
                    b"malformed request".to_vec(),
                )));
            }
        };
        if !self.authorized(caller, ServiceAction::Write) {
            return Ok(ApiResult::Reply(error_reply(
                request.request_id,
                ReplyStatus::Forbidden,
                self.node.current_term(),
                b"forbidden".to_vec(),
            )));
        }
        if matches!(
            request.command.kind(),
            r9_domstate::record::ServiceCommandKind::MigrationPrepare
                | r9_domstate::record::ServiceCommandKind::MigrationCommit
                | r9_domstate::record::ServiceCommandKind::MigrationAbort
        ) && !self.migration_authorized(caller, &request.command)
        {
            return Ok(ApiResult::Reply(error_reply(
                request.request_id,
                ReplyStatus::Forbidden,
                self.node.current_term(),
                b"forbidden migration initiator".to_vec(),
            )));
        }
        let request_id = request.request_id;
        if let Some(existing) = self.node.machine().request_digests.get(&request_id) {
            let encoded = request.encode();
            let digest = r9_domstate::record::blake3_label(
                b"r9 domstate request\0",
                &encoded[..encoded.len() - 32],
            );
            if *existing != digest {
                return Ok(ApiResult::Reply(error_reply(
                    request_id,
                    ReplyStatus::Conflict,
                    self.node.current_term(),
                    b"conflict: same request id with different body".to_vec(),
                )));
            }
        }
        if self.node.role() != Role::Leader {
            let leader = self.node.leader_id();
            let endpoint = self
                .node
                .leader_id()
                .and_then(|id| self.config().voter_index(&id))
                .map(|i| i as u16);
            return Ok(ApiResult::Reply(ServiceReply {
                request_id,
                status: ReplyStatus::NotLeader,
                current_term: self.node.current_term(),
                leader,
                leader_endpoint_index: endpoint,
                payload: Vec::new(),
            }));
        }
        match self.node.propose(now_ns, request_id, raw.to_vec(), transport) {
            Ok(ProposalOutcome::Duplicate { reply }) | Ok(ProposalOutcome::Applied { reply, .. }) => {
                let reply = ServiceReply::decode(&reply)
                    .map_err(|_| RaftError::Storage("service: stored reply decode failed"))?;
                Ok(ApiResult::Reply(reply))
            }
            Ok(ProposalOutcome::Pending { index }) => Ok(ApiResult::Pending { index }),
            Err(RaftError::NotLeader { current_term, leader, leader_endpoint_index }) => {
                Ok(ApiResult::Reply(ServiceReply {
                    request_id,
                    status: ReplyStatus::NotLeader,
                    current_term,
                    leader,
                    leader_endpoint_index: leader_endpoint_index.map(|i| i as u16),
                    payload: Vec::new(),
                }))
            }
            Err(RaftError::NoQuorum) => Ok(ApiResult::Reply(error_reply(
                request_id,
                ReplyStatus::NoQuorum,
                self.node.current_term(),
                b"no quorum".to_vec(),
            ))),
            Err(RaftError::JournalFull) => Ok(ApiResult::Reply(error_reply(
                request_id,
                ReplyStatus::JournalFull,
                self.node.current_term(),
                b"journal full".to_vec(),
            ))),
            Err(RaftError::InvalidCommand) => Ok(ApiResult::Reply(error_reply(
                request_id,
                ReplyStatus::Invalid,
                self.node.current_term(),
                b"invalid command".to_vec(),
            ))),
            Err(e) => Err(e),
        }
    }

    pub fn reply(&self, request_id: &Id) -> Option<ServiceReply> {
        self.node
            .reply(request_id)
            .and_then(|raw| ServiceReply::decode(raw).ok())
    }
}

fn error_reply(request_id: Id, status: ReplyStatus, term: u64, payload: Vec<u8>) -> ServiceReply {
    let max = MAX_SERVICE_REPLY_BYTES as usize;
    let payload = if payload.len() > max { payload[..max].to_vec() } else { payload };
    ServiceReply {
        request_id,
        status,
        current_term: term,
        leader: None,
        leader_endpoint_index: None,
        payload,
    }
}

pub fn fresh_caller(domain: &Id, cluster_id: &Id) -> AuthenticatedCaller {
    AuthenticatedCaller {
        noise_session: true,
        node_credential_verified: true,
        crl_fresh: true,
        publication_current: true,
        scope: expected_scope(domain, cluster_id),
        action: ServiceAction::Write,
        principal_uid: Some(42),
        initiator_node_id: None,
        initiator_incarnation: None,
        source_credential_verified: false,
        destination_credential_verified: false,
        caller_context_digest: None,
    }
}

/// Fresh authenticated destination-`migd` caller for a prepared migration.
pub fn fresh_migration_caller(
    domain: &Id,
    cluster_id: &Id,
    record: &r9_domstate::record::MigrationRecord,
) -> AuthenticatedCaller {
    let mut caller = fresh_caller(domain, cluster_id);
    caller.principal_uid = Some(42);
    caller.source_credential_verified = true;
    caller.destination_credential_verified = true;
    caller.initiator_node_id = Some(record.dst_node_id);
    caller.initiator_incarnation = Some(record.dst_node_incarnation);
    caller.caller_context_digest = Some(record.caller_context_digest);
    caller
}
