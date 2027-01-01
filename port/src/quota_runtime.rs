//! Serving-node domain-quota background lifecycle (plan 06-20).
//!
//! Acquires missing allowance, renews at the frozen 10 s lease age (or when
//! local headroom is low), checkpoints every 5 s, and returns unused
//! allowance on clean shutdown.  Service and checkpoint I/O run without any
//! allowance, meter, policy or FID lock held.

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crypto::mac::Blake3;
use r9_domstate::client::{CheckpointStore, ServiceTransport};
use r9_domstate::record::{Id, Owner, ZERO_ID};

use crate::domain_quota::DomainQuotaClient;
use crate::quota_transport::{DomstateTransport, QuotaLinkFactory};

pub const RENEWAL_START_MS: u64 = 10_000;
pub const CHECKPOINT_CADENCE_MS: u64 = 5_000;
const RETRY_MS: u64 = 500;

/// Acquire/renew headroom requested by this serving node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuotaGrant {
    pub bytes: u64,
    pub ops: u64,
    pub fids: u64,
}

impl QuotaGrant {
    pub const fn new(bytes: u64, ops: u64, fids: u64) -> Self {
        Self { bytes, ops, fids }
    }
}

/// Static per-serving-node quota configuration file.
pub struct QuotaNodeConfig {
    pub fixture: crate::quota_transport::DomstateFixture,
    pub fixture_dir: String,
    pub serving_slot: u8,
    pub incarnation: u64,
    pub grant: QuotaGrant,
    pub checkpoint_path: Option<String>,
    pub restore_owner: Option<Owner>,
}

/// Parse a serving-node quota config and load its authenticated fixture.
pub fn load_quota_config(
    config_path: &str,
    read_file: &mut dyn FnMut(&str, usize) -> Result<Vec<u8>, &'static str>,
) -> Result<QuotaNodeConfig, &'static str> {
    let raw = read_file(config_path, 4096)?;
    let text = core::str::from_utf8(&raw).map_err(|_| "quota config: utf8")?;
    let mut slot = None;
    let mut incarnation = None;
    let mut bytes = None;
    let mut ops = None;
    let mut fids = None;
    let mut fixture_dir = None;
    let mut checkpoint_path = None;
    let mut restore_owner = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (key, value) = line.split_once('=').ok_or("quota config: field")?;
        let key = key.trim();
        let value = value.trim();
        match key {
            "slot" => slot = Some(value.parse::<u8>().map_err(|_| "quota config: slot")?),
            "incarnation" => {
                incarnation = Some(value.parse::<u64>().map_err(|_| "quota config: incarnation")?)
            }
            "bytes" => bytes = Some(value.parse::<u64>().map_err(|_| "quota config: bytes")?),
            "ops" => ops = Some(value.parse::<u64>().map_err(|_| "quota config: ops")?),
            "fids" => fids = Some(value.parse::<u64>().map_err(|_| "quota config: fids")?),
            "fixture" => {
                if !value.starts_with('/') || value.as_bytes().contains(&0) {
                    return Err("quota config: fixture path");
                }
                fixture_dir = Some(String::from(value));
            }
            "checkpoint" => {
                if value.is_empty() || value.as_bytes().contains(&0) {
                    return Err("quota config: checkpoint path");
                }
                checkpoint_path = Some(String::from(value));
            }
            "owner" => {
                let mut parts = value.split(':');
                let kind = parts.next().ok_or("quota config: owner")?.parse::<u8>().map_err(|_| "quota config: owner")?;
                let slot = parts.next().ok_or("quota config: owner")?.parse::<u16>().map_err(|_| "quota config: owner")?;
                let uid = parts.next().ok_or("quota config: owner")?.parse::<u64>().map_err(|_| "quota config: owner")?;
                if parts.next().is_some() {
                    return Err("quota config: owner");
                }
                let owner = Owner { kind, provider_slot: slot, uid };
                owner.validate().map_err(|_| "quota config: owner")?;
                restore_owner = Some(owner);
            }
            _ => return Err("quota config: unknown field"),
        }
    }
    let serving_slot = slot.ok_or("quota config: missing slot")?;
    let incarnation = incarnation.ok_or("quota config: missing incarnation")?;
    if incarnation == 0 {
        return Err("quota config: zero incarnation");
    }
    let grant = QuotaGrant::new(
        bytes.ok_or("quota config: missing bytes")?,
        ops.ok_or("quota config: missing ops")?,
        fids.ok_or("quota config: missing fids")?,
    );
    let fixture_dir = fixture_dir.ok_or("quota config: missing fixture")?;
    let mut fixture_read = |name: &str, limit: usize| -> Result<Vec<u8>, &'static str> {
        let path = format!("{fixture_dir}/{name}");
        read_file(&path, limit)
    };
    let fixture = crate::quota_transport::DomstateFixture::load(serving_slot, &mut fixture_read)?;
    Ok(QuotaNodeConfig {
        fixture,
        fixture_dir,
        serving_slot,
        incarnation,
        grant,
        checkpoint_path,
        restore_owner,
    })
}

struct PendingAcquire {
    request_id: Id,
    lease_id: Id,
    issued_ms: u64,
    retry_at: u64,
}

struct PendingRenew {
    lease_id: Id,
    request_id: Id,
    issued_ms: u64,
    retry_at: u64,
}

/// Runtime worker body; generic over the service transport and checkpoint
/// store so host tests, the kernel listener and the live serving-node agent
/// exercise the same lifecycle.
pub struct QuotaRuntime<T: ServiceTransport, S: CheckpointStore> {
    client: Arc<DomainQuotaClient>,
    transport: T,
    grant: QuotaGrant,
    checkpoint: Option<S>,
    acquire_pending: BTreeMap<Owner, PendingAcquire>,
    renew_pending: BTreeMap<Owner, PendingRenew>,
    next_seq: u64,
    last_checkpoint_ms: Option<u64>,
    events: Vec<String>,
    clock: Option<fn() -> u64>,
    sleep: Option<fn(u64)>,
}

impl<T: ServiceTransport, S: CheckpointStore> QuotaRuntime<T, S> {
    pub fn new(
        client: Arc<DomainQuotaClient>,
        transport: T,
        grant: QuotaGrant,
        checkpoint: Option<S>,
    ) -> Self {
        Self {
            client,
            transport,
            grant,
            checkpoint,
            acquire_pending: BTreeMap::new(),
            renew_pending: BTreeMap::new(),
            next_seq: 1,
            last_checkpoint_ms: None,
            events: Vec::new(),
            clock: None,
            sleep: None,
        }
    }

    /// Supply the wall clock (unix milliseconds) and a sleep function used
    /// while a clean-shutdown return waits out a clock-rollback refusal.
    pub fn with_clock(mut self, clock: fn() -> u64, sleep: fn(u64)) -> Self {
        self.clock = Some(clock);
        self.sleep = Some(sleep);
        self
    }

    pub fn client(&self) -> Arc<DomainQuotaClient> {
        Arc::clone(&self.client)
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    pub fn drain_events(&mut self) -> Vec<String> {
        core::mem::take(&mut self.events)
    }

    fn next_id(&mut self, label: &[u8], node: Id) -> Id {
        let mut seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1).max(1);
        if seq == 0 {
            seq = 1;
        }
        let mut h = Blake3::new();
        h.update(label);
        h.update(&node);
        h.update(&seq.to_le_bytes());
        let hash = h.finalize();
        let mut id = [0u8; 16];
        id.copy_from_slice(&hash[..16]);
        if id == ZERO_ID {
            id[0] = 1;
        }
        id
    }

    fn now_ms(now_unix_ms: u64) -> u64 {
        if now_unix_ms == 0 { 1 } else { now_unix_ms }
    }

    /// Advance acquisition, renewal, and checkpoint work.  Never performs I/O
    /// while holding a client/allowance lock; a failed service call is retried
    /// with the same request id.
    pub fn step(&mut self, now_unix_ms: u64) {
        let now = Self::now_ms(now_unix_ms);
        let node = self.client.serving_node_id();
        let demands = self.client.take_demands();
        for owner in demands {
            if self.acquire_pending.contains_key(&owner)
                || self.renew_pending.contains_key(&owner)
            {
                continue;
            }
            if let Some(lease_id) = self.client.known_lease_id(owner) {
                // A known lease (possibly expired locally) is renewed first;
                // the service keeps the original idempotency identity.
                let request_id = self.next_id(b"r9 quota renew demand\0", node);
                self.renew_pending.insert(
                    owner,
                    PendingRenew {
                        lease_id,
                        request_id,
                        issued_ms: now,
                        retry_at: now,
                    },
                );
            } else {
                let lease_id = self.next_id(b"r9 quota lease\0", node);
                let request_id = self.next_id(b"r9 quota acquire\0", node);
                self.acquire_pending.insert(
                    owner,
                    PendingAcquire {
                        request_id,
                        lease_id,
                        issued_ms: now,
                        retry_at: now,
                    },
                );
            }
        }

        let mut acquire_owners: Vec<Owner> = self.acquire_pending.keys().copied().collect();
        acquire_owners.sort();
        for owner in acquire_owners {
            let Some(pending) = self.acquire_pending.get(&owner) else { continue };
            if now < pending.retry_at {
                continue;
            }
            let request_id = pending.request_id;
            let lease_id = pending.lease_id;
            let issued_ms = pending.issued_ms;
            match self.client.acquire_from_service(
                &mut self.transport,
                request_id,
                lease_id,
                owner,
                self.grant.bytes,
                self.grant.ops,
                self.grant.fids,
                issued_ms,
                issued_ms,
            ) {
                Ok(record) => {
                    self.acquire_pending.remove(&owner);
                    self.events.push(format!(
                        "quota-runtime: acquire owner={}:{} lease={:02x?} bytes={} ops={} fids={} state={:?}",
                        record.owner.kind,
                        record.owner.uid,
                        record.lease_id[0],
                        record.byte_headroom_grant,
                        record.op_headroom_grant,
                        record.fid_headroom_grant,
                        record.state
                    ));
                }
                Err(err) => {
                    if err.0 == "domain quota: no quorum" || err.0 == "domain quota: invalid" {
                        // NoQuorum/Invalid means the command was not committed
                        // under this request id; refresh the id and timestamp so
                        // the next attempt is not a stale clock rollback.
                        let new_request = self.next_id(b"r9 quota acquire\0", node);
                        if let Some(p) = self.acquire_pending.get_mut(&owner) {
                            p.request_id = new_request;
                            p.issued_ms = now;
                            p.retry_at = now.saturating_add(RETRY_MS);
                        }
                    } else if terminal_service_error(err.0) {
                        self.acquire_pending.remove(&owner);
                        self.events.push(format!(
                            "quota-runtime: acquire-terminal owner={}:{} reason={}",
                            owner.kind, owner.uid, err.0
                        ));
                    } else if let Some(p) = self.acquire_pending.get_mut(&owner) {
                        p.retry_at = now.saturating_add(RETRY_MS);
                    }
                }
            }
        }

        let active = self.client.active_lease_views(now);
        for view in active {
            let due = now >= view.issue_unix_ms.saturating_add(RENEWAL_START_MS)
                || view.byte_remaining <= self.grant.bytes / 4
                || view.op_remaining <= self.grant.ops / 4;
            if (due || self.renew_pending.contains_key(&view.owner))
                && !matches!(view.state, r9_domstate::record::LeaseState::Revoked)
            {
                let view_owner = view.owner;
                let view_lease_id = view.lease_id;
                if let Some(pending) = self.renew_pending.get_mut(&view_owner) {
                    if now < pending.retry_at {
                        continue;
                    }
                } else {
                    let request_id = self.next_id(b"r9 quota renew\0", node);
                    self.renew_pending.insert(
                        view_owner,
                        PendingRenew {
                            lease_id: view_lease_id,
                            request_id,
                            issued_ms: now,
                            retry_at: now,
                        },
                    );
                }
                let Some(pending) = self.renew_pending.get(&view_owner) else { continue };
                let request_id = pending.request_id;
                let lease_id = pending.lease_id;
                let issued_ms = pending.issued_ms;
                match self.client.renew_from_service(
                    &mut self.transport,
                    request_id,
                    lease_id,
                    view_owner,
                    self.grant.bytes,
                    self.grant.ops,
                    self.grant.fids,
                    issued_ms,
                    issued_ms,
                ) {
                    Ok(record) => {
                        self.renew_pending.remove(&view_owner);
                        self.events.push(format!(
                            "quota-runtime: renew owner={}:{} lease={:02x?} bytes={} ops={} fids={} expiry={}",
                            record.owner.kind,
                            record.owner.uid,
                            record.lease_id[0],
                            record.byte_headroom_grant,
                            record.op_headroom_grant,
                            record.fid_headroom_grant,
                            record.expiry_unix_ms
                        ));
                    }
                    Err(err) => {
                        if err.0 == "domain quota: no quorum" || err.0 == "domain quota: invalid" {
                            // Not committed under this request id: refresh the
                            // id and timestamp and retry the same lease.
                            let new_request = self.next_id(b"r9 quota renew\0", node);
                            if let Some(p) = self.renew_pending.get_mut(&view_owner) {
                                p.request_id = new_request;
                                p.issued_ms = now;
                                p.retry_at = now.saturating_add(RETRY_MS);
                            }
                        } else if terminal_service_error(err.0) {
                            self.renew_pending.remove(&view_owner);
                            let _ = self.client.retire_lease_local(view_lease_id);
                            let new_lease = self.next_id(b"r9 quota lease\0", node);
                            let new_request = self.next_id(b"r9 quota acquire\0", node);
                            self.acquire_pending.insert(
                                view_owner,
                                PendingAcquire {
                                    request_id: new_request,
                                    lease_id: new_lease,
                                    issued_ms: now,
                                    retry_at: now,
                                },
                            );
                            self.events.push(format!(
                                "quota-runtime: renew-terminal owner={}:{} reason={}",
                                view_owner.kind, view_owner.uid, err.0
                            ));
                        } else if let Some(p) = self.renew_pending.get_mut(&view_owner) {
                            p.retry_at = now.saturating_add(RETRY_MS);
                        }
                    }
                }
            }
        }

        if let Some(store) = self.checkpoint.as_mut() {
            let due = self
                .last_checkpoint_ms
                .is_none_or(|last| now >= last.saturating_add(CHECKPOINT_CADENCE_MS));
            if due {
                let active: Vec<_> = self
                    .client
                    .active_lease_views(now)
                    .into_iter()
                    .filter(|view| {
                        now < view.expiry_unix_ms
                            && !matches!(
                                view.state,
                                r9_domstate::record::LeaseState::Expired
                                    | r9_domstate::record::LeaseState::Revoked
                            )
                    })
                    .collect();
                if !active.is_empty() {
                    for view in active {
                        match self.client.checkpoint_lease_shared(
                            store,
                            view.owner,
                            ZERO_ID,
                            0,
                            0,
                            true,
                            now,
                        ) {
                            Ok(raw) => self.events.push(format!(
                                "quota-runtime: checkpoint owner={}:{} gen={} bytes={} ops={}",
                                view.owner.kind,
                                view.owner.uid,
                                raw.get(8).copied().unwrap_or(0),
                                view.byte_remaining,
                                view.op_remaining
                            )),
                            Err(_) => self.events.push(format!(
                                "quota-runtime: checkpoint-error owner={}:{}",
                                view.owner.kind, view.owner.uid
                            )),
                        }
                    }
                    self.last_checkpoint_ms = Some(now);
                } else {
                    self.last_checkpoint_ms = Some(now);
                }
            }
        }
    }

    /// Clean teardown: checkpoint the remaining local state and return unused
    /// allowance to the service with bounded idempotent retries.
    pub fn shutdown(&mut self, now_unix_ms: u64) {
        let now = Self::now_ms(now_unix_ms);
        let node = self.client.serving_node_id();
        let active = self.client.active_lease_views(now);
        if let Some(store) = self.checkpoint.as_mut() {
            for view in active.iter() {
                if now >= view.expiry_unix_ms {
                    continue;
                }
                match self.client.checkpoint_lease_shared(
                    store,
                    view.owner,
                    ZERO_ID,
                    0,
                    0,
                    true,
                    now,
                ) {
                    Ok(_) => self.events.push(format!(
                        "quota-runtime: checkpoint owner={}:{} shutdown=true",
                        view.owner.kind, view.owner.uid
                    )),
                    Err(_) => self.events.push(format!(
                        "quota-runtime: checkpoint-error owner={}:{} shutdown=true",
                        view.owner.kind, view.owner.uid
                    )),
                }
            }
        }
        for view in active {
            let mut request_id = self.next_id(b"r9 quota return\0", node);
            let mut returned = false;
            let mut last_error = "";
            let mut attempt_now = now;
            let mut attempt = 0u32;
            loop {
                match self.client.return_to_service(
                    &mut self.transport,
                    request_id,
                    view.lease_id,
                    view.owner,
                    attempt_now,
                ) {
                    Ok(_) => {
                        returned = true;
                        break;
                    }
                    Err(err) => {
                        last_error = err.0;
                        if err.0 == "domain quota: no quorum" || err.0 == "domain quota: invalid" {
                            // Not committed under this request id: either the
                            // service had no quorum, or another serving node's
                            // newer timestamp made this return a clock
                            // rollback. Refresh the id and wait for this
                            // node's clock to pass that timestamp.
                            attempt += 1;
                            if attempt >= RETURN_ATTEMPTS {
                                break;
                            }
                            if let Some(sleep) = self.sleep {
                                sleep(RETURN_RETRY_MS);
                            }
                            attempt_now = match self.clock {
                                Some(clock) => Self::now_ms(clock()),
                                None => attempt_now.saturating_add(RETURN_RETRY_MS),
                            };
                            request_id = self.next_id(b"r9 quota return\0", node);
                        } else if terminal_service_error(err.0) {
                            break;
                        } else {
                            attempt += 1;
                            if attempt >= RETURN_ATTEMPTS {
                                break;
                            }
                            if let Some(sleep) = self.sleep {
                                sleep(RETURN_RETRY_MS);
                            }
                            if let Some(clock) = self.clock {
                                attempt_now = Self::now_ms(clock());
                            }
                        }
                    }
                }
            }
            self.events.push(format!(
                "quota-runtime: return owner={}:{} lease={:02x?} ok={} err={}",
                view.owner.kind, view.owner.uid, view.lease_id[0], returned, last_error
            ));
        }
    }
}

fn terminal_service_error(message: &str) -> bool {
    matches!(
        message,
        "domain quota: conflict"
            | "domain quota: bound exceeded"
            | "domain quota: forbidden"
            | "domain quota: invalid"
            | "domain quota: journal full"
    )
}

/// Bounded clean-shutdown return retries (each waits `RETURN_RETRY_MS`).
const RETURN_ATTEMPTS: u32 = 40;
const RETURN_RETRY_MS: u64 = 250;

/// Type-erased worker control held by a listener/agent.
pub trait QuotaLifecycle: Send {
    fn step(&mut self, now_unix_ms: u64);
    fn shutdown(&mut self, now_unix_ms: u64);
    fn drain_events(&mut self) -> Vec<String>;
}

impl<T: ServiceTransport + Send, S: CheckpointStore + Send> QuotaLifecycle for QuotaRuntime<T, S> {
    fn step(&mut self, now_unix_ms: u64) {
        QuotaRuntime::step(self, now_unix_ms);
    }
    fn shutdown(&mut self, now_unix_ms: u64) {
        QuotaRuntime::shutdown(self, now_unix_ms);
    }
    fn drain_events(&mut self) -> Vec<String> {
        QuotaRuntime::drain_events(self)
    }
}

/// Build a runtime around the live `DomstateTransport` and its fixture.
pub fn runtime_for_transport<F: QuotaLinkFactory, S: CheckpointStore>(
    client: Arc<DomainQuotaClient>,
    transport: DomstateTransport<F>,
    grant: QuotaGrant,
    checkpoint: Option<S>,
) -> QuotaRuntime<DomstateTransport<F>, S> {
    QuotaRuntime::new(client, transport, grant, checkpoint)
}
