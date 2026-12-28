//! Canonical enrollment service driving the default `/mnt/enroll` route.

#![forbid(unsafe_code)]

use std::path::PathBuf;

use crypto::identity::{AuthorityKey, CertificateRef, ParsedCredential, RootPin, Subject, Uid};
use domctl::issue::{LedgerWitness, Order, Ticket, Target, Writer};
use r9_enroll::Snapshot;
use r9_identity_store::Store;
use r9term_proto::enrollment::EnrollmentQr;
use zeroize::Zeroizing;

use crate::issue::durable::{Owner, TicketBook};
use crate::issue::{Claims, Outcome};
use crate::ticket_store::{TicketRole, TicketStore};
use crate::wire_bundle::{CLAIM_REQ_LEN, ClaimRequest};

/// Issuer ledger and witness material for the default serving route.
pub struct IssuerMaterial {
    pub ledger_root: PathBuf,
    pub signer: AuthorityKey,
    pub root_seed: [u8; 32],
    pub witness: LedgerWitness,
}

/// Fresh or restored durable state for the default serving route.
pub struct ServiceConfig {
    pub trust_record: Vec<u8>,
    pub crl: Vec<u8>,
    pub gateway: ParsedCredential,
    pub notify: [u8; 32],
    pub domain_psk: Option<[u8; 32]>,
    pub tickets_dir: PathBuf,
    pub owner_dir: PathBuf,
    pub ticketbook_dir: PathBuf,
    pub publication: Store,
    pub issuer: IssuerMaterial,
    pub pop_ttl_secs: u16,
    pub lifetime_epochs: u16,
    pub capacity: usize,
    pub create: bool,
}

/// The canonical enrollment service's state.
pub struct EnrollmentService {
    owner: Owner,
    trust_record: Vec<u8>,
    crl: Vec<u8>,
    gateway_bytes: Vec<u8>,
    domain_psk: Option<[u8; 32]>,
    domain: String,
    pin: RootPin,
    signer: AuthorityKey,
    root_seed: Zeroizing<[u8; 32]>,
    ledger_root: PathBuf,
    witness: LedgerWitness,
    tickets: TicketStore,
    pop_ttl_secs: u16,
    lifetime_epochs: u16,
    last_bundle: Vec<u8>,
}

impl Drop for EnrollmentService {
    fn drop(&mut self) {
        if let Some(psk) = self.domain_psk.as_mut() {
            psk.fill(0);
            core::hint::black_box(psk);
        }
    }
}

fn snapshot(trust_record: &[u8], crl: &[u8]) -> Result<Snapshot, String> {
    Snapshot::read(trust_record, crl).map_err(|e| format!("trust snapshot refused: {e}"))
}

impl EnrollmentService {
    /// Build the canonical service from trusted material and durable state.
    pub fn new(config: ServiceConfig) -> Result<Self, String> {
        let ServiceConfig {
            trust_record,
            crl,
            gateway,
            notify,
            domain_psk,
            tickets_dir,
            owner_dir,
            ticketbook_dir,
            publication,
            issuer,
            pop_ttl_secs,
            lifetime_epochs,
            capacity,
            create,
        } = config;
        if notify == [0; 32] {
            return Err("gateway notification key must be nonzero".into());
        }
        let snap = snapshot(&trust_record, &crl)?;
        let pin = *snap.trust(&gateway.leaf().fields.static_x25519_pub)
            .map_err(|_| "invalid trust snapshot".to_string())?
            .pin;
        if issuer.signer != pin.key {
            return Err("serving signer must be the pinned root authority key".into());
        }
        let domain = snap.domain().to_string();
        if gateway.leaf().fields.subject != Subject::Node {
            return Err("expected node-only gateway credential".into());
        }
        let gateway_bytes = gateway.to_bytes().map_err(|e| format!("{e:?}"))?;
        let mut claims = Claims::new(&snap, gateway, notify, capacity)
            .map_err(|e| format!("claims refused: {e:?}"))?;
        if let Some(psk) = domain_psk {
            claims = claims.with_domain_psk(psk);
        }
        let owner = if create {
            let book = TicketBook::create(&ticketbook_dir, pin.domain)
                .map_err(|e| format!("ticket book refused: {e:?}"))?;
            Owner::create(&owner_dir, book, claims, publication)
                .map_err(|e| format!("owner creation refused: {e:?}"))?
        } else {
            let book = TicketBook::open(&ticketbook_dir, pin.domain)
                .map_err(|e| format!("ticket book refused: {e:?}"))?;
            Owner::open(&owner_dir, book, claims, publication)
                .map_err(|e| format!("owner open refused: {e:?}"))?
        };
        Ok(Self {
            owner,
            trust_record,
            crl,
            gateway_bytes,
            domain_psk,
            domain,
            pin,
            signer: issuer.signer,
            root_seed: Zeroizing::new(issuer.root_seed),
            ledger_root: issuer.ledger_root,
            witness: issuer.witness,
            tickets: TicketStore::new(tickets_dir),
            pop_ttl_secs,
            lifetime_epochs,
            last_bundle: Vec::new(),
        })
    }

    fn snapshot(&self) -> Result<Snapshot, String> {
        snapshot(&self.trust_record, &self.crl)
    }

    /// Handle a `Twrite` to `/enroll/claim`.
    pub fn claim(&mut self, request: &[u8], now_unix: u64) -> Result<(), String> {
        if request.len() != CLAIM_REQ_LEN {
            return Err(format!("claim request must be exactly {CLAIM_REQ_LEN} bytes"));
        }
        let req = ClaimRequest::from_bytes(request).map_err(str::to_string)?;
        let ticket = self.tickets.redeem_ticket_once(&req, now_unix).map_err(str::to_string)?;
        let snap = self.snapshot()?;
        let gateway = ParsedCredential::from_bytes(&self.gateway_bytes)
            .map_err(|e| format!("gateway credential refused: {e:?}"))?;
        let gateway_pub = gateway.leaf().fields.static_x25519_pub;
        let trust = snap.trust(&gateway_pub).map_err(|_| "trust snapshot refused".to_string())?;
        let list = trust.crl.fresh(trust.now_unix).map_err(|e| format!("CRL refused: {e:?}"))?;
        let epoch = crypto::crl::current_epoch(list.fields().current_epoch, trust.epoch_floor);
        if ticket.domain != self.domain {
            return Err("ticket domain does not match the serving domain".into());
        }
        let subject = match ticket.role {
            TicketRole::User => {
                let uid = Uid::new(ticket.principal_uid).map_err(|_| "bad user uid".to_string())?;
                Subject::User(uid)
            }
            TicketRole::Node => {
                if ticket.principal_uid != 0 {
                    return Err("a node ticket has uid 0".into());
                }
                Subject::Node
            }
        };
        let expires = epoch
            .checked_add(self.lifetime_epochs)
            .ok_or_else(|| "certificate lifetime overflows epoch".to_string())?;
        let qr = EnrollmentQr::online(
            self.pin,
            &self.domain,
            &ticket.gateway_dial,
            gateway_pub,
            ticket.token,
            &ticket.enroll_endpoint,
        )
        .map_err(|e| format!("ticket QR refused: {e:?}"))?;
        let order = Order {
            signer: self.signer,
            subject,
            beacon_signing_pub: ticket.beacon_pub,
            groups: &ticket.groups,
            valid_from: epoch,
            expires,
            target: Target::Ticket(Ticket {
                qr: &qr,
                expires_unix: ticket.expires_unix,
                pop_ttl_secs: self.pop_ttl_secs,
            }),
        };
        let approval = order.approve(&self.pin, &self.root_seed).map_err(|e| format!("{e:?}"))?;
        let mut writer = Writer::open(
            &self.ledger_root,
            self.pin.domain,
            self.signer,
            &self.root_seed,
            None,
            &mut self.witness,
        )
        .map_err(|e| format!("{e:?}"))?;
        let bytes = self
            .owner
            .claim(&snap, &mut writer, order, &approval, request)
            .map_err(|e| format!("{e:?}"))?;
        self.last_bundle = bytes;
        Ok(())
    }

    /// The canonical bundle produced by the last successful claim.
    pub fn last_bundle(&self) -> &[u8] {
        &self.last_bundle
    }

    /// Handle a `Twrite` to `/enroll/pop`.
    pub fn pop(&mut self, record: &[u8], _now_unix: u64) -> Result<Outcome, String> {
        let snap = self.snapshot()?;
        self.owner.confirm(&snap, record).map_err(|e| format!("{e:?}"))
    }

    /// Whether a complete certificate reference is active.
    pub fn is_active(&self, reference: CertificateRef) -> bool {
        match self.snapshot() {
            Ok(snap) => self.owner.active(&snap, reference).is_ok(),
            Err(_) => false,
        }
    }

    /// Reap pending claims whose deadline has passed.
    pub fn expired(&mut self, now_unix: u64) -> Result<Vec<CertificateRef>, String> {
        self.owner.expired(now_unix).map_err(|e| format!("{e:?}"))
    }

    /// Drop claims revoked by a fresh CRL.
    pub fn reconcile(&mut self) -> Result<(), String> {
        let snap = self.snapshot()?;
        self.owner.reconcile(&snap).map_err(|e| format!("{e:?}"))
    }

    /// The signer's domain.
    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// The signer's root authority key id.
    pub fn root_ca_kid(&self) -> u16 {
        self.pin.key.kid.get()
    }
}
