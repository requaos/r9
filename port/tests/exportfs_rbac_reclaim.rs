//! `ExportSession` RBAC enforcement and `Treclaim(LIVE_SWAP)` dispatch pins.
//!
//! The RBAC legs drive a canonical `R9RBAC\0\0` policy through the sealed transport and
//! prove native, anonymous and federated principals are gated at walk/open/
//! read/write, including zero-reconnect demotion after an in-place policy
//! swap.  The reclaim legs drive the batch body through the sealed Control
//! lane and prove the two-phase swap is atomic, revoke-free and leaves every
//! lease generation untouched.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crypto::identity::{
    AuthorityKey, CrlFields, Domain, Gid, IssuerId, KeyId, RootPin, Uid, VerifiedCrl,
};
use crypto::key::{DalekEd25519, Ed25519Signer, Key};
use ds::idset64::IdSet64;
use ds::tpht::store::BoxedStore;
use port::chan::msg::{self, Msg};
use port::chan::tlv::Exts;
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::NOTAG;
use port::dat::{ORDWR, OREAD, OWRITE, Qid};
use port::devmnt::{ClientBootstrapDriver, FactotumRpcChan, MntAuthError};
use port::exportfs::{
    DialectDecision, ExportSession, ExportVfs, RbacPolicyHandle, ReclaimCrl,
    ServerBootstrapDriver, SimpleVfs,
};
use port::fid::{StatefulHandle, VolatilityClass};
use port::lease::{LeaseBroker, LeaseControl, LeaseError, LeaseHub, LeaseTable, LeaseWait};
use port::mcslock::{Lock, LockNode};
use port::quota_enforcer::PrincipalMeterTable;
use port::domain_quota::DomainQuotaClient;
use r9_domstate::record::{LeaseRecord, LeaseState, Owner as DomainOwner, ZERO_HASH, ZERO_ID};
use port::migration_wire::{
    RECLAIM_FLAG_ATOMIC_2PL, RECLAIM_FLAG_LIVE_SWAP, RECLAIM_STATUS_ABORTED_CRL,
    RECLAIM_STATUS_ABORTED_VALIDATION, RECLAIM_STATUS_COMMITTED, ReclaimSwapEntry,
    ReclaimSwapResult, RreclaimBatchHdr, TreclaimBatchHdr,
};
use port::reclaim_batch::{ReclaimCallerCtx, LeaseMode};
use r9_rbac::wire::scope_path_hash64;
use r9_rbac::{
    DecodedPolicy, DecodedRbacHeader, DirectoryLabels, PermMask, PrincipalRecord, ProjectionRecord,
    ProviderRecord, QuotaBinding, QuotaBindingKind, QuotaPolicy, QuotaProfile, QuotaProfileId,
    ScopeMode, ScopeRecord, ScopeRuleEntry,
};

const SECRET: [u8; 32] = [0x55; 32];

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn local_identity(uid_value: u64, seq: u64) -> port::quota_enforcer::VerifiedIdentity {
    let value = uid(uid_value);
    port::quota_enforcer::VerifiedIdentity::domain_member(0, value, value, seq)
}

fn assert_eq_groups(groups: &IdSet64) {
    assert_eq!(groups.iter().collect::<Vec<_>>(), vec![1, 2, 63, 64]);
}

mod certified {
    use super::*;
    use crypto::key::{DalekEd25519, Ed25519Signer};
    use crypto::identity::*;
    use crypto::mac::Blake3;
    use port::exportfs::{CertifiedExport, ExportAuthority};
    use r9_rbac::membership::{PolicyLimits, writer::*};
    use std::sync::atomic::AtomicBool;

    const WIDE:u64 = 4294967297;
    #[test]
    fn certified_bootstrap_never_delegates_or_accepts_an_unbound_exchange() {
        let mut driver = ServerBootstrapDriver::certified(9, TransportConfig::default());
        let legacy = frame(wire::TVERSION, NOTAG, &body(&Msg::Tversion {msize:8192, version:b"9P2000".to_vec(), feature_mask: None }));
        assert!(driver.on_plain_frame(&legacy, &mut MockFactotum).is_err());
        let mut driver = ServerBootstrapDriver::certified(9, TransportConfig::default());
        for (opcode,tag,msg) in [
            (wire::TVERSION, NOTAG, Msg::Tversion {msize:8192, version:port::chan::VERSION_AEAD.to_vec(), feature_mask: None }),
            (wire::TAUTH,1,Msg::Tauth{afid:7,uname:b"ada".to_vec(),aname:Vec::new()}),
            (wire::TWRITE,2,Msg::Twrite{fid:7,offset:0,data:b"exchange".to_vec()}),
        ] {
            driver.on_plain_frame(&frame(opcode,tag,&body(&msg)), &mut MockFactotum).unwrap();
        }
        let read=frame(wire::TREAD,3,&body(&Msg::Tread{fid:7,offset:0,count:512}));
        assert!(driver.on_plain_frame(&read,&mut MockFactotum).is_err());
    }
    struct Guard {
        alive: AtomicBool,
        policy: Option<RbacPolicyHandle>,
    }
    impl ExportAuthority for Guard {
        fn current(&self, binding:&CertifiedExport)->bool {
            binding.origin == Principal::User(binding.leaf.domain,Uid::new(WIDE).unwrap())
                && binding.leaf.serial.get()==WIDE && self.alive.load(Ordering::Acquire)
        }
        fn permits(&self,_:&CertifiedExport,_:&[u8],msg:&Msg)->bool {
            if self.policy.is_none() {
                return matches!(msg, Msg::Tattach{..}|Msg::Twalk{..}|Msg::Tread{..});
            }
            matches!(msg,
                Msg::Tattach{..}|Msg::Twalk{..}|Msg::Topen{..}|Msg::Tread{..}
                |Msg::Twrite{..}|Msg::Tcreate{..}|Msg::Tremove{..}|Msg::Tstat{..}
                |Msg::Twstat{..}|Msg::Tclunk{..}|Msg::Tflush{..}|Msg::Tsync{..}
                |Msg::Tstream{..})
        }
        fn policy(&self)->Option<RbacPolicyHandle> { self.policy.clone() }
    }

    #[test]
    fn wide_grant_owns_fids_until_revocation_and_refuses_legacy_adoption() {
        let seed=&[3;32];
        let pin=RootPin{domain:Domain::from_name("test"),key:AuthorityKey { issuer_id:IssuerId::new([1;16]).unwrap(),kid:KeyId::new(5).unwrap(),ed25519_pub:DalekEd25519.pubkey_from_seed(seed) }};
        let domain=pin.domain;
        let uid=Uid::new(WIDE).unwrap();
        let groups=IdSet64::from_sorted_unique(&[WIDE]).unwrap();
        let fields=CertificateFields{reference:CertificateRef{domain,issuer_id:pin.key.issuer_id,serial:Serial::new(WIDE).unwrap()},issuer_kid:pin.key.kid,subject:Subject::User(uid),static_x25519_pub:[15;32],beacon_signing_pub:DalekEd25519.pubkey_from_seed(&[9;32]),valid_from:1,expires:9};
        let parsed=ParsedCredential::new(BundledCertificate::sign(fields,&groups,seed).unwrap(),None).unwrap();
        let mut old_cred=parsed.to_bytes().unwrap();
        old_cred[..8].copy_from_slice(b"R9CRED02");
        assert!(ParsedCredential::from_bytes(&old_cred).is_err());
        let list=CrlFields{seq:1,min_valid_epoch:1,current_epoch:9}.sign(&pin,&IdSet64::new(),&[],seed).unwrap();
        let state=CrlState::restore(VerifiedCrl::verify(&list,&pin,100).unwrap());
        let peer=parsed.verify(&pin,&fields.static_x25519_pub,9,&state.fresh(100).unwrap()).unwrap();
        let users=b"4294967297:ada::\ng4294967297:import::\n";
        let sig=directory::sign(&pin,1,users,seed).unwrap();
        let labels=VerifiedLabels::verify_users(&pin,"test",&sig,users,1).unwrap();
        let limits=PolicyLimits{image_bytes:4096,referenced_bytes:4096,sets:GROUP_LIMITS};
        let image=Policy{domain,sequence:WIDE,issued_epoch:1,min_valid_epoch:1,providers:vec![Provider{slot:0,origin:domain,enabled:true,ceiling:groups.clone()}],mappings:vec![Mapping{slot:0,uid,mapped_uid:uid,projected:groups.clone()}],projections:vec![]}.sign(&labels,seed,limits).unwrap();
        let policy=labels.verify_policy(&image,9,1,limits).unwrap();
        let effective=policy.resolve(0,&peer).unwrap();
        let token=[7;32];
        let mut frame=vec![0;groups.encoded_len().unwrap()];
        groups.encode_into(&mut frame).unwrap();
        let mut grant=vec![0;144];
        grant[..8].copy_from_slice(b"R9GRANT\0");
        grant[8..12].copy_from_slice(&(144+frame.len() as u32).to_le_bytes());
        grant[12]=3;
        grant[14]=9;
        grant[16..32].copy_from_slice(&domain.0);
        grant[32..48].copy_from_slice(pin.key.issuer_id.as_bytes());
        grant[48..56].copy_from_slice(&WIDE.to_le_bytes());
        grant[56..64].copy_from_slice(&WIDE.to_le_bytes());
        grant[64..80].copy_from_slice(&domain.0);
        let mut h=Blake3::new();
        h.update(b"r9 mesh groups\0"); h.update(&domain.0); h.update(&frame);
        grant[80..112].copy_from_slice(&h.finalize());
        grant[112..].copy_from_slice(&token);
        grant.extend_from_slice(&frame);
        let (mut server,mut client)=new_session();
        server.set_peer(Some(fields.node_id().0),Some(token));
        let guard=Arc::new(Guard{alive:AtomicBool::new(true),policy:None});
        for byte in [32,52,60,80,112] {
            grant[byte]^=1;
            assert!(server.bind_certified(&peer,&effective,&grant,guard.clone()).is_err());
            grant[byte]^=1;
        }
        server.bind_certified(&peer,&effective,&grant,guard.clone()).unwrap();
        let mut vfs=SimpleVfs::new();
        vfs.add_file(b"file",b"contents");
        let attach=Msg::Tattach{fid:1,afid:0,uname:b"ada".to_vec(),aname:vec![]};
        let exts=Exts{cap_token:Some(&token),..Default::default()};
        assert!(matches!(one_rpc_ext(&mut client,&mut server,&mut vfs,wire::TATTACH,1,&exts,&attach),Msg::Rattach{..}));
        assert!(matches!(walk(&mut client,&mut server,&mut vfs,2,1,2,b"file"),Msg::Rwalk{..}));
        assert!(server.adopt_transport(new_session().0).is_err());
        let write=Msg::Twrite{fid:2,offset:0,data:vec![7]};
        assert!(matches!(one_rpc(&mut client,&mut server,&mut vfs,wire::TWRITE,3,&write),Msg::Rerror{..}));
        guard.alive.store(false,Ordering::Release);
        let read=Msg::Tread{fid:2,offset:0,count:8};
        let mut packet=client.seal(wire::TREAD,4,[0;8],&Exts::default(),&body(&read),0).unwrap();
        assert!(server.handle_packet(&mut packet,&mut vfs,0,&mut MockFactotum).is_err());
    }

    #[test]
    fn certified_rbac_quota_ops_and_live_demotion_and_old_grant_rejection() {
        use r9_rbac::{QuotaBinding, QuotaBindingKind, QuotaPolicy, QuotaProfile, QuotaProfileId, ScopeRuleEntry};
        let seed=&[3;32];
        let pin=RootPin{domain:Domain::from_name("test"),key:AuthorityKey { issuer_id:IssuerId::new([1;16]).unwrap(),kid:KeyId::new(5).unwrap(),ed25519_pub:DalekEd25519.pubkey_from_seed(seed) }};
        let domain=pin.domain;
        let uid=Uid::new(WIDE).unwrap();
        let groups=IdSet64::from_sorted_unique(&[WIDE]).unwrap();
        let fields=CertificateFields{reference:CertificateRef{domain,issuer_id:pin.key.issuer_id,serial:Serial::new(WIDE).unwrap()},issuer_kid:pin.key.kid,subject:Subject::User(uid),static_x25519_pub:[15;32],beacon_signing_pub:DalekEd25519.pubkey_from_seed(&[9;32]),valid_from:1,expires:9};
        let parsed=ParsedCredential::new(BundledCertificate::sign(fields,&groups,seed).unwrap(),None).unwrap();
        let mut old_cred=parsed.to_bytes().unwrap();
        old_cred[..8].copy_from_slice(b"R9CRED02");
        assert!(ParsedCredential::from_bytes(&old_cred).is_err());
        let list=CrlFields{seq:1,min_valid_epoch:1,current_epoch:9}.sign(&pin,&IdSet64::new(),&[],seed).unwrap();
        let state=CrlState::restore(VerifiedCrl::verify(&list,&pin,100).unwrap());
        let peer=parsed.verify(&pin,&fields.static_x25519_pub,9,&state.fresh(100).unwrap()).unwrap();
        let users=b"4294967297:ada::\ng4294967297:import::\n";
        let sig=directory::sign(&pin,1,users,seed).unwrap();
        let labels=VerifiedLabels::verify_users(&pin,"test",&sig,users,1).unwrap();
        let limits=PolicyLimits{image_bytes:4096,referenced_bytes:4096,sets:GROUP_LIMITS};
        let image=Policy{domain,sequence:WIDE,issued_epoch:1,min_valid_epoch:1,providers:vec![Provider{slot:0,origin:domain,enabled:true,ceiling:groups.clone()}],mappings:vec![Mapping{slot:0,uid,mapped_uid:uid,projected:groups.clone()}],projections:vec![]}.sign(&labels,seed,limits).unwrap();
        let policy=labels.verify_policy(&image,9,1,limits).unwrap();
        let effective=policy.resolve(0,&peer).unwrap();
        let mut decoded=policy.decoded().clone();
        decoded.providers[0].allowed_perm_ceiling=PermMask::ALL_V1;
        decoded.principals[0].active_roles=vec![1];
        decoded.scope_role_rules=vec![ScopeRuleEntry{scope_id:0,role_id:1,allow:PermMask::ALL_V1,guard_deny:PermMask::EMPTY}];
        let custom=QuotaProfile{sustained_bps:1_000_000,burst_bytes:100_000,max_iops:100,max_stateful_fids:8,qos_class:1,flags:0};
        decoded.quota=QuotaPolicy{profiles:vec![QuotaProfile::unlimited(),QuotaProfile::default_anon(),custom],bindings:vec![QuotaBinding{kind:QuotaBindingKind::PrincipalOverride,scope_present:false,scope_id:0,provider_slot:0,role_id:0,principal_uid:WIDE,quota_id:QuotaProfileId(2)}]};
        decoded.quota.validate().unwrap();
        decoded.header.quota_profile_count=3;
        decoded.header.quota_binding_count=1;
        let policy_handle=policy_handle(decoded);
        let token=[7;32];
        let mut frame=vec![0;groups.encoded_len().unwrap()];
        groups.encode_into(&mut frame).unwrap();
        let mut grant=vec![0;144];
        grant[..8].copy_from_slice(b"R9GRANT\0");
        grant[8..12].copy_from_slice(&(144+frame.len() as u32).to_le_bytes());
        grant[12]=3;
        grant[14]=9;
        grant[16..32].copy_from_slice(&domain.0);
        grant[32..48].copy_from_slice(pin.key.issuer_id.as_bytes());
        grant[48..56].copy_from_slice(&WIDE.to_le_bytes());
        grant[56..64].copy_from_slice(&WIDE.to_le_bytes());
        grant[64..80].copy_from_slice(&domain.0);
        let mut h=Blake3::new();
        h.update(b"r9 mesh groups\0"); h.update(&domain.0); h.update(&frame);
        grant[80..112].copy_from_slice(&h.finalize());
        grant[112..].copy_from_slice(&token);
        grant.extend_from_slice(&frame);
        let (mut server,mut client)=new_session();
        server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
        server.set_peer(Some(fields.node_id().0),Some(token));
        let guard=Arc::new(Guard{alive:AtomicBool::new(true),policy:Some(Arc::clone(&policy_handle))});
        let mut old_magic=grant.clone();
        old_magic[..8].copy_from_slice(b"R9GRANT2");
        assert!(server.bind_certified(&peer,&effective,&old_magic,guard.clone()).is_err());
        server.bind_certified(&peer,&effective,&grant,guard.clone()).unwrap();
        assert_eq!(server.fid_quota_id(1),None);
        let mut vfs=SimpleVfs::new();
        vfs.add_file(b"file",b"contents");
        let attach=Msg::Tattach{fid:1,afid:0,uname:b"ada".to_vec(),aname:vec![]};
        let exts=Exts{cap_token:Some(&token),..Default::default()};
        assert!(matches!(one_rpc_ext(&mut client,&mut server,&mut vfs,wire::TATTACH,1,&exts,&attach),Msg::Rattach{..}));
        assert!(matches!(walk(&mut client,&mut server,&mut vfs,2,1,2,b"file"),Msg::Rwalk{..}));
        assert!(matches!(open(&mut client,&mut server,&mut vfs,3,2,ORDWR as u8),Msg::Ropen{..}));
        assert_eq!(server.fid_quota_id(2),Some(QuotaProfileId(2)));
        assert!(matches!(one_rpc(&mut client,&mut server,&mut vfs,wire::TWRITE,4,&Msg::Twrite{fid:2,offset:0,data:b"new".to_vec()}),Msg::Rwrite{count:3}));
        let stat = match one_rpc(&mut client,&mut server,&mut vfs,wire::TSTAT,5,&Msg::Tstat{fid:2}) {
            Msg::Rstat{stat} => stat,
            other => panic!("expected Rstat, got {other:?}"),
        };
        assert!(!stat.is_empty());
        assert!(matches!(one_rpc(&mut client,&mut server,&mut vfs,wire::TWSTAT,6,&Msg::Twstat{fid:2,stat}),Msg::Rwstat));
        let create=Msg::Tcreate{fid:1,name:b"made".to_vec(),perm:0o666,mode:OWRITE as u8};
        assert!(matches!(one_rpc(&mut client,&mut server,&mut vfs,wire::TCREATE,7,&create),Msg::Rcreate{..}));
        assert!(matches!(one_rpc(&mut client,&mut server,&mut vfs,wire::TREMOVE,8,&Msg::Tremove{fid:1}),Msg::Rremove));
        {
            let node=LockNode::new();
            let mut p=policy_handle.lock(&node);
            p.header.policy_seq=WIDE+1;
            p.scope_role_rules[0].allow=PermMask::WALK;
        }
        assert_permission_denied(one_rpc(&mut client,&mut server,&mut vfs,wire::TREAD,9,&Msg::Tread{fid:2,offset:0,count:8}));
        guard.alive.store(false,Ordering::Release);
        let read=Msg::Tread{fid:2,offset:0,count:8};
        let mut packet=client.seal(wire::TREAD,10,[0;8],&Exts::default(),&body(&read),0).unwrap();
        assert!(server.handle_packet(&mut packet,&mut vfs,0,&mut MockFactotum).is_err());
    }
}

struct MockFactotum;

impl FactotumRpcChan for MockFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(b"server exchange bytes".to_vec())
    }
    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(Key::from_bytes(SECRET))
    }
}

struct CapFactotum {
    cap: [u8; 32],
}

impl FactotumRpcChan for CapFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(b"server exchange bytes".to_vec())
    }
    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(Key::from_bytes(SECRET))
    }
    fn cap_token(&mut self) -> Option<[u8; 32]> {
        Some(self.cap)
    }
}

fn body(message: &Msg) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).expect("the message encodes");
    out
}

fn frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn plain_exchange(
    server: &mut ServerBootstrapDriver,
    factotum: &mut dyn FactotumRpcChan,
    mut client: ClientBootstrapDriver,
) -> (ExportSession, Session) {
    let tversion = frame(
        wire::TVERSION,
        NOTAG,
        &body(&Msg::Tversion { msize: 8192, version: port::chan::VERSION_AEAD.to_vec(), feature_mask: None }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) =
        server.on_plain_frame(&tversion, factotum).expect("the server answers Tversion");
    match decision {
        Some(DialectDecision::NativeAead { negotiated_msize }) => assert_eq!(negotiated_msize, 8192),
        other => panic!("expected NativeAead, got {other:?}"),
    }
    client.absorb(&rversion);

    let tauth = frame(
        wire::TAUTH,
        1,
        &body(&Msg::Tauth { afid: 7, uname: b"glenda".to_vec(), aname: Vec::new() }),
    );
    client.absorb(&tauth);
    let (rauth, _, _) = server.on_plain_frame(&tauth, factotum).expect("Rauth");
    client.absorb(&rauth);

    let twrite = frame(
        wire::TWRITE,
        2,
        &body(&Msg::Twrite { fid: 7, offset: 0, data: b"client exchange bytes".to_vec() }),
    );
    client.absorb(&twrite);
    let (rwrite, _, _) = server.on_plain_frame(&twrite, factotum).expect("Rwrite");
    client.absorb(&rwrite);

    let tread = frame(wire::TREAD, 3, &body(&Msg::Tread { fid: 7, offset: 0, count: 512 }));
    client.absorb(&tread);
    let (rread, session, _) = server.on_plain_frame(&tread, factotum).expect("Rread");
    client.absorb(&rread);
    let session = *session.expect("the final Tread finishes the session");
    let secret = factotum.session_secret().expect("the factotum secret");
    (session, client.finish(secret))
}

fn new_session() -> (ExportSession, Session) {
    let mut server = ServerBootstrapDriver::new(9, TransportConfig::default());
    let mut factotum = MockFactotum;
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    plain_exchange(&mut server, &mut factotum, client)
}

fn new_session_with(epoch: u16, cap: [u8; 32]) -> (ExportSession, Session) {
    let mut server = ServerBootstrapDriver::new(epoch, TransportConfig::default());
    let mut factotum = CapFactotum { cap };
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    plain_exchange(&mut server, &mut factotum, client)
}

fn one_rpc(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    typ: u8,
    tag: u16,
    message: &Msg,
) -> Msg {
    one_rpc_ext(client, server, vfs, typ, tag, &Exts::default(), message)
}

fn one_rpc_ext(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    typ: u8,
    tag: u16,
    exts: &Exts<'_>,
    message: &Msg,
) -> Msg {
    let mut packet = client
        .seal(typ, tag, [0u8; 8], exts, &body(message), 0)
        .expect("the client seals");
    let mut factotum = MockFactotum;
    let replies = server.handle_packet(&mut packet, vfs, 0, &mut factotum).expect("the server handles");
    let mut reply = replies.into_iter().next().expect("the server replies");
    let verified = client
        .open(Unverified::new(&mut reply, 8192).expect("the reply frames"), 0)
        .expect("the client opens the reply");
    msg::decode_body(verified.header().typ, verified.body()).expect("the reply decodes")
}

fn attach(client: &mut Session, server: &mut ExportSession, vfs: &mut dyn ExportVfs) {
    let reply = one_rpc(
        client,
        server,
        vfs,
        wire::TATTACH,
        1,
        &Msg::Tattach { fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() },
    );
    assert!(matches!(reply, Msg::Rattach { .. }), "attach reply: {reply:?}");
}

fn walk(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    tag: u16,
    fid: u32,
    newfid: u32,
    name: &[u8],
) -> Msg {
    one_rpc(
        client,
        server,
        vfs,
        wire::TWALK,
        tag,
        &Msg::Twalk { fid, newfid, wname: vec![name.to_vec()] },
    )
}

fn open(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    tag: u16,
    fid: u32,
    mode: u8,
) -> Msg {
    one_rpc(client, server, vfs, wire::TOPEN, tag, &Msg::Topen { fid, mode })
}

fn assert_permission_denied(reply: Msg) {
    match reply {
        Msg::Rerror { ename } => assert_eq!(ename, b"permission denied"),
        other => panic!("expected Rerror(permission denied), got {other:?}"),
    }
}

fn rbac_policy(seq: u64, demoted: bool) -> DecodedPolicy {
    let native_allow = if demoted {
        PermMask::WALK
    } else {
        PermMask::WALK
            .union(PermMask::READ)
            .union(PermMask::WRITE)
            .union(PermMask::CREATE)
            .union(PermMask::REMOVE)
            .union(PermMask::STREAM)
            .union(PermMask::LEASE_READ)
            .union(PermMask::LEASE_WRITE)
    };
    let read_stat = PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
    let domain_hash = [0u8; 16];
    let rules = vec![
        ScopeRuleEntry {
            scope_id: 0,
            role_id: 1,
            allow: PermMask::WALK.union(PermMask::CREATE).union(PermMask::REMOVE),
            guard_deny: PermMask::EMPTY,
        },
        ScopeRuleEntry {
            scope_id: 1,
            role_id: 1,
            allow: native_allow,
            guard_deny: PermMask::EMPTY,
        },
        ScopeRuleEntry {
            scope_id: 2,
            role_id: 2,
            allow: PermMask::WALK.union(PermMask::READ),
            guard_deny: PermMask::EMPTY,
        },
    ];
    let scopes = vec![
        ScopeRecord {
            scope_id: 0,
            parent_scope_id: 0,
            canon_path: "/".to_string(),
            path_hash64: scope_path_hash64(&domain_hash, "/"),
            scope_mode: ScopeMode::PosixGroupSet,
            stateless_epoch: 1,
            flags: 0,
        },
        ScopeRecord {
            scope_id: 1,
            parent_scope_id: 0,
            canon_path: "/hello".to_string(),
            path_hash64: scope_path_hash64(&domain_hash, "/hello"),
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 1,
            flags: 0,
        },
        ScopeRecord {
            scope_id: 2,
            parent_scope_id: 0,
            canon_path: "/fed".to_string(),
            path_hash64: scope_path_hash64(&domain_hash, "/fed"),
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 1,
            flags: 0,
        },
    ];
    let principals = vec![
        PrincipalRecord {
            provider_slot: 0,
            flags: 1,
            uid: uid(1001),
            mapped_uid: uid(1001),
            projected_groups: IdSet64::new(),
            active_roles: vec![1],
            overrides: Vec::new(),
        },
        PrincipalRecord {
            provider_slot: 0,
            flags: 0,
            uid: uid(1002),
            mapped_uid: uid(1002),
            projected_groups: IdSet64::new(),
            active_roles: Vec::new(),
            overrides: Vec::new(),
        },
        PrincipalRecord {
            provider_slot: 1,
            flags: 1,
            uid: uid(4011),
            mapped_uid: uid(5001),
            projected_groups: set(&[64]),
            active_roles: vec![2],
            overrides: Vec::new(),
        },
    ];
    let quota = QuotaPolicy::default();
    DecodedPolicy {
        header: DecodedRbacHeader {
            issuer_kid: 1,
            flags: 0,
            policy_seq: seq,
            issued_epoch: 1,
            min_valid_epoch: 0,
            anon_perm_ceiling: PermMask::WALK.union(PermMask::READ),
            anon_flags: 0,
            anon_role_id: None,
            domain_hash,
            provider_count: 2,
            claim_count: 0,
            scope_count: scopes.len() as u32,
            rule_count: rules.len() as u32,
            principal_count: principals.len() as u32,
            projection_count: 0,
            quota_profile_count: quota.profiles.len() as u32,
            quota_binding_count: quota.bindings.len() as u32,
            arena_byte_len: 0,
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            body_blake3: [0u8; 32],
            ed25519_sig: [0u8; 64],
        },
        providers: vec![
            ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: domain_hash,
                group_ceiling: IdSet64::new(),
                allowed_perm_ceiling: PermMask::ALL_V1,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 0,
            },
            ProviderRecord {
                provider_slot: 1,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: [2; 16],
                group_ceiling: set(&[64]),
                allowed_perm_ceiling: read_stat,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 0,
            },
        ],
        claims: Vec::new(),
        scopes,
        scope_role_rules: rules,
        principals,
        projections: vec![ProjectionRecord {
            provider_slot: 1,
            origin_gid: Gid(64),
            serving_gid: Gid(64),
        }],
        quota,
        directory: DirectoryLabels {
            sequence: 1,
            digest: [0u8; 32],
            user_labels: Vec::new(),
            group_labels: Vec::new(),
            block_len: 56,
        },
    }
}

fn policy_handle(policy: DecodedPolicy) -> RbacPolicyHandle {
    Arc::new(Lock::new("rbac-policy", policy))
}

#[test]
fn rbac_native_user_walks_opens_reads_and_writes_over_the_sealed_session() {
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    server.set_rbac_policy(policy_handle(rbac_policy(7, false)));
    server.set_verified_identity(local_identity(1001, 7)).unwrap();
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", b"hello from exportfs");
    attach(&mut client, &mut server, &mut vfs);

    assert!(matches!(walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"), Msg::Rwalk { .. }));
    assert!(matches!(open(&mut client, &mut server, &mut vfs, 3, 2, ORDWR as u8), Msg::Ropen { .. }));
    match one_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        4,
        &Msg::Tread { fid: 2, offset: 0, count: 64 },
    ) {
        Msg::Rread { data } => assert_eq!(data, b"hello from exportfs"),
        other => panic!("expected Rread, got {other:?}"),
    }
    match one_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWRITE,
        5,
        &Msg::Twrite { fid: 2, offset: 0, data: b"bye".to_vec() },
    ) {
        Msg::Rwrite { count } => assert_eq!(count, 3),
        other => panic!("expected Rwrite, got {other:?}"),
    }
}

#[test]
fn rbac_unauthorized_and_anonymous_principals_get_permission_denied() {
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    server.set_rbac_policy(policy_handle(rbac_policy(7, false)));
    server.set_verified_identity(local_identity(1002, 7)).unwrap();
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", b"secret");
    attach(&mut client, &mut server, &mut vfs);
    assert_permission_denied(walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"));

    let (mut anon_server, mut anon_client) = new_session();
    anon_server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    anon_server.set_rbac_policy(policy_handle(rbac_policy(7, false)));
    anon_server.set_principal_uid(None);
    anon_server.set_anonymous_child(0).expect("anonymous child fixture");
    let mut anon_vfs = SimpleVfs::new();
    anon_vfs.add_file(b"hello", b"secret");
    attach(&mut anon_client, &mut anon_server, &mut anon_vfs);
    assert_permission_denied(walk(&mut anon_client, &mut anon_server, &mut anon_vfs, 2, 1, 2, b"hello"));
}

#[test]
fn rbac_full_u64_policy_sequence_does_not_alias_across_2_pow_32() {
    for (old_seq, new_seq) in [(0u64, 1u64 << 32), (1u64, (1u64 << 32) + 1)] {
        let (mut server, mut client) = new_session();
        let policy = policy_handle(rbac_policy(old_seq, false));
        server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
        server.set_rbac_policy(Arc::clone(&policy));
        server.set_verified_identity(local_identity(1001, 7)).unwrap();
        let mut vfs = SimpleVfs::new();
        vfs.add_file(b"hello", b"hello");
        attach(&mut client, &mut server, &mut vfs);
        assert!(matches!(
            walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"),
            Msg::Rwalk { .. }
        ));
        assert!(matches!(
            open(&mut client, &mut server, &mut vfs, 3, 2, OREAD as u8),
            Msg::Ropen { .. }
        ));
        {
            let node = LockNode::new();
            *policy.lock(&node) = rbac_policy(new_seq, true);
        }
        assert_permission_denied(one_rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TREAD,
            4,
            &Msg::Tread { fid: 2, offset: 0, count: 8 },
        ));
    }
}

#[test]
fn rbac_federated_principal_is_read_only() {
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    server.set_rbac_policy(policy_handle(rbac_policy(7, false)));
    server
        .set_verified_identity(port::quota_enforcer::VerifiedIdentity::federated(
            1,
            uid(4011),
            uid(5001),
            7,
        ))
        .unwrap();
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"fed", b"roads payload");
    attach(&mut client, &mut server, &mut vfs);

    assert!(matches!(walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"fed"), Msg::Rwalk { .. }));
    assert!(matches!(open(&mut client, &mut server, &mut vfs, 3, 2, OREAD as u8), Msg::Ropen { .. }));
    match one_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        4,
        &Msg::Tread { fid: 2, offset: 0, count: 64 },
    ) {
        Msg::Rread { data } => assert_eq!(data, b"roads payload"),
        other => panic!("expected Rread, got {other:?}"),
    }
    assert_permission_denied(open(&mut client, &mut server, &mut vfs, 5, 2, OWRITE as u8));
}

#[test]
fn rbac_hot_reload_demotes_an_open_fid_without_a_reconnect() {
    let (mut server, mut client) = new_session();
    let policy = policy_handle(rbac_policy(7, false));
    server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    server.set_rbac_policy(Arc::clone(&policy));
    server.set_verified_identity(local_identity(1001, 7)).unwrap();
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", b"hello");
    attach(&mut client, &mut server, &mut vfs);

    assert!(matches!(walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"), Msg::Rwalk { .. }));
    assert!(matches!(open(&mut client, &mut server, &mut vfs, 3, 2, ORDWR as u8), Msg::Ropen { .. }));
    assert!(matches!(
        one_rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TREAD,
            4,
            &Msg::Tread { fid: 2, offset: 0, count: 8 }
        ),
        Msg::Rread { .. }
    ));

    {
        let node = LockNode::new();
        *policy.lock(&node) = rbac_policy(8, true);
    }

    assert_permission_denied(one_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        5,
        &Msg::Tread { fid: 2, offset: 0, count: 8 },
    ));
    assert_permission_denied(one_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWRITE,
        6,
        &Msg::Twrite { fid: 2, offset: 0, data: b"x".to_vec() },
    ));
}

#[test]
fn rbac_create_and_remove_require_their_masks() {
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    server.set_rbac_policy(policy_handle(rbac_policy(7, false)));
    server.set_verified_identity(local_identity(1001, 7)).unwrap();
    let mut vfs = SimpleVfs::new();
    attach(&mut client, &mut server, &mut vfs);

    let create = Msg::Tcreate {
        fid: 1,
        name: b"new".to_vec(),
        perm: 0o666,
        mode: OWRITE as u8,
    };
    assert!(matches!(
        one_rpc(&mut client, &mut server, &mut vfs, wire::TCREATE, 2, &create),
        Msg::Rcreate { .. }
    ));
    assert!(matches!(
        one_rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TREMOVE,
            3,
            &Msg::Tremove { fid: 1 }
        ),
        Msg::Rremove
    ));

    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    server.set_rbac_policy(policy_handle(rbac_policy(7, false)));
    server.set_verified_identity(local_identity(1002, 7)).unwrap();
    let mut vfs = SimpleVfs::new();
    attach(&mut client, &mut server, &mut vfs);
    assert_permission_denied(one_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TCREATE,
        4,
        &create,
    ));
}

#[test]
fn domain_allowance_exhaustion_refuses_data_exempts_control_and_tracks_fids() {
    let policy = quota_policy_with_profile(
        7,
        quota_profile(1_000_000, 100_000, 1000, 4),
    );
    let node = [0xA1; 16];
    let authority = [0x31; 16];
    let client = Arc::new(DomainQuotaClient::with_node(authority, node, 1));
    let owner = DomainOwner { kind: 1, provider_slot: 0, uid: 1001 };
    let lease = LeaseRecord {
        domain: authority,
        issuer_id: [0x11; 16],
        owner,
        serving_node_id: node,
        node_incarnation: 1,
        lease_id: [0x81; 16],
        commit_term: 1,
        commit_index: 1,
        policy_seq: 7,
        meter_generation: 1,
        gcra_cursor_rel_ns: 0,
        gcra_debt_rel_ns: 0,
        byte_headroom_grant: 10,
        op_headroom_grant: 4,
        fid_headroom_grant: 1,
        issue_unix_ms: 1,
        expiry_unix_ms: 30_001,
        remaining_monotonic_budget_ns: 30_000_000_000,
        state: LeaseState::Active,
        acquire_request_id: [0x01; 16],
        renew_request_id: ZERO_ID,
        return_request_id: ZERO_ID,
        digest: ZERO_HASH,
    }
    .finish();
    client.install_lease(&lease).expect("lease installs");

    let (mut server, mut client_session) = new_session();
    server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    server.set_quota_domain(Arc::clone(&client));
    server.set_rbac_policy(policy);
    server.set_verified_identity(local_identity(1001, 7)).expect("verified");
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", b"0123456789abcdef");
    attach(&mut client_session, &mut server, &mut vfs);
    assert!(matches!(
        walk(&mut client_session, &mut server, &mut vfs, 2, 1, 2, b"hello"),
        Msg::Rwalk { .. }
    ));
    assert!(matches!(
        open(&mut client_session, &mut server, &mut vfs, 3, 2, OREAD as u8),
        Msg::Ropen { .. }
    ));
    assert_eq!(client.open_fids(owner), 1);
    // attach+walk+open each charged one op; four op lease leaves one op and
    // ten bytes; the read spends eight bytes locally without an RPC.
    match one_rpc(
        &mut client_session,
        &mut server,
        &mut vfs,
        wire::TREAD,
        4,
        &Msg::Tread { fid: 2, offset: 0, count: 8 },
    ) {
        Msg::Rread { data } => assert_eq!(data, &b"01234567"[..]),
        other => panic!("expected Rread, got {other:?}"),
    }
    let spent = client.lease_view(owner, 0).expect("lease view");
    assert_eq!(spent.byte_remaining, 2);
    assert_eq!(spent.op_remaining, 1);
    // Exhausting the byte allowance refuses data before the backend.
    match one_rpc(
        &mut client_session,
        &mut server,
        &mut vfs,
        wire::TREAD,
        5,
        &Msg::Tread { fid: 2, offset: 0, count: 8 },
    ) {
        Msg::Rerror { ename } => assert_eq!(ename, b"quota allowance unavailable"),
        other => panic!("expected allowance rejection, got {other:?}"),
    }
    // Control remains exempt and clunk releases the domain FID slot exactly once.
    assert!(matches!(
        one_rpc(
            &mut client_session,
            &mut server,
            &mut vfs,
            wire::TCLUNK,
            6,
            &Msg::Tclunk { fid: 2 },
        ),
        Msg::Rclunk
    ));
    assert_eq!(client.open_fids(owner), 0);
    assert_eq!(spent.expiry_unix_ms, 30_001);
}

// ---------------------------------------------------------------------------
// Treclaim(LIVE_SWAP)
// ---------------------------------------------------------------------------

const SRC: u32 = 1001;
const DST: u32 = 1002;
const UID: u32 = 0x5150;
const EPOCH: u16 = 9;
const SRC_NODE: [u8; 16] = [1; 16];
const DST_NODE: [u8; 16] = [2; 16];
const HANDOFF_KEY: [u8; 32] = [0xA7; 32];
// `SimpleVfs` assigns path 1 to its root and 2, 3 to the two added files.
const Q_WRITE: u64 = 2;
const Q_READ: u64 = 3;

struct LeasedVfs {
    inner: SimpleVfs,
}

impl LeasedVfs {
    fn new() -> LeasedVfs {
        LeasedVfs { inner: SimpleVfs::new() }
    }

    fn add_file(&mut self, name: &[u8], bytes: &[u8]) -> Qid {
        self.inner.add_file(name, bytes)
    }
}

impl ExportVfs for LeasedVfs {
    fn root_qid(&self) -> Qid {
        self.inner.root_qid()
    }
    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        self.inner.walk(from, name)
    }
    fn read(&mut self, qid: &Qid, offset: u64, count: u32) -> core::result::Result<Vec<u8>, &'static str> {
        self.inner.read(qid, offset, count)
    }
    fn write(&mut self, qid: &Qid, offset: u64, data: &[u8]) -> core::result::Result<u32, &'static str> {
        self.inner.write(qid, offset, data)
    }
    fn clunk(&mut self, qid: &Qid) {
        self.inner.clunk(qid)
    }
    fn volatility(&self, _qid: &Qid) -> VolatilityClass {
        VolatilityClass::Leased
    }
}

#[derive(Default)]
struct FakeLease {
    writes: AtomicUsize,
}

impl LeaseBroker for FakeLease {
    fn acquire_read(&self, qid: u64, _client: u32, _now: u64) -> Result<u64, LeaseError> {
        Ok(if qid == Q_READ { 5 } else { 1 })
    }
    fn request_write(&self, qid: u64, writer: u32, now: u64) -> Result<Option<LeaseWait>, LeaseError> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        Ok(Some(LeaseWait {
            qid_path: qid,
            writer,
            lease_gen: 7,
            deadline_ms: now.saturating_add(5_000),
        }))
    }
    fn wait(&self, wait: &LeaseWait, _now: &dyn Fn() -> u64) -> Result<u64, LeaseError> {
        Ok(wait.lease_gen)
    }
    fn on_revoke_ack(&self, _qid: u64, _client: u32) -> Result<bool, LeaseError> {
        Ok(true)
    }
    fn release(&self, _qid: u64, _client: u32) -> Result<(), LeaseError> {
        Ok(())
    }
    fn is_client_fenced(&self, _client: u32) -> bool {
        false
    }
    fn register(&self, _client: u32, _control: Arc<dyn LeaseControl>) {}
    fn deregister(&self, _client: u32) {}
}

fn caller() -> ReclaimCallerCtx {
    ReclaimCallerCtx {
        src_client_id: SRC,
        dst_client_id: DST,
        dst_node_id: DST_NODE,
        principal_uid: Some(uid(u64::from(UID))),
        src_cert_serial: 0x11,
        dst_cert_serial: 0x22,
    }
}

fn request(nonce: u64, entries: &[ReclaimSwapEntry]) -> Vec<u8> {
    let mut hdr = TreclaimBatchHdr {
        flags: RECLAIM_FLAG_LIVE_SWAP | RECLAIM_FLAG_ATOMIC_2PL,
        entry_count: entries.len() as u16,
        batch_nonce: nonce,
        src_node_id: SRC_NODE,
        dst_node_id: DST_NODE,
        handoff_proof: [0u8; 32],
    };
    hdr.handoff_proof = hdr.compute_handoff_proof(&HANDOFF_KEY);
    let mut raw = vec![0u8; TreclaimBatchHdr::LEN + entries.len() * ReclaimSwapEntry::LEN];
    hdr.encode(&mut raw[..TreclaimBatchHdr::LEN]).expect("the request header encodes");
    for (index, entry) in entries.iter().enumerate() {
        let offset = TreclaimBatchHdr::LEN + index * ReclaimSwapEntry::LEN;
        entry
            .encode(&mut raw[offset..offset + ReclaimSwapEntry::LEN])
            .expect("the request entry encodes");
    }
    raw
}

fn entry(
    fgrp_fd: u32,
    handle: StatefulHandle,
    volatility: VolatilityClass,
    mode: LeaseMode,
    expected_lease_gen: u64,
) -> ReclaimSwapEntry {
    ReclaimSwapEntry {
        fgrp_fd,
        volatility,
        requested_lease_mode: mode as u8,
        handle,
        expected_lease_gen,
    }
}

struct Reply {
    hdr: RreclaimBatchHdr,
    results: Vec<ReclaimSwapResult>,
}

fn reclaim(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    raw: &[u8],
) -> Reply {
    let exts = Exts { cap_token: Some(&HANDOFF_KEY), ..Exts::default() };
    let mut packet = client
        .seal(wire::TRECLAIM, 0x8100, [0u8; 8], &exts, raw, 0)
        .expect("the client seals the reclaim");
    let mut factotum = MockFactotum;
    let replies = server
        .handle_packet(&mut packet, vfs, 0, &mut factotum)
        .expect("the server handles the reclaim");
    assert_eq!(replies.len(), 1, "a live swap emits exactly the Rreclaim, no revoke frames");
    let mut reply = replies.into_iter().next().unwrap();
    let verified = client
        .open(Unverified::new(&mut reply, 16384).expect("the reply frames"), 0)
        .expect("the client opens the reply");
    assert_eq!(verified.header().typ, wire::RRECLAIM);
    let hdr = RreclaimBatchHdr::decode(verified.body()).expect("the reply header decodes");
    assert_eq!(
        verified.body().len(),
        RreclaimBatchHdr::LEN + hdr.committed_count as usize * ReclaimSwapResult::LEN,
        "the reply length matches committed_count"
    );
    let mut results = Vec::new();
    for index in 0..hdr.committed_count as usize {
        let offset = RreclaimBatchHdr::LEN + index * ReclaimSwapResult::LEN;
        results.push(
            ReclaimSwapResult::decode(&verified.body()[offset..offset + ReclaimSwapResult::LEN])
                .expect("the result decodes"),
        );
    }
    Reply { hdr, results }
}


const RECLAIM_CRL_SEED: [u8; 32] = [0x5A; 32];

fn reclaim_pin() -> RootPin {
    RootPin {
        domain: Domain::from_name("reclaim.test"),
        key: AuthorityKey {
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&RECLAIM_CRL_SEED),
        },
    }
}

fn reclaim_crl(serials: &[u64], uids: &[u64]) -> ReclaimCrl {
    let pin = reclaim_pin();
    let ss = IdSet64::from_sorted_unique(serials).unwrap();
    let us = IdSet64::from_sorted_unique(uids).unwrap();
    let issuers = if ss.is_empty() { Vec::new() } else { vec![(pin.key.issuer_id, &ss)] };
    let bytes = CrlFields { seq: 1, min_valid_epoch: 0, current_epoch: 1 }
        .sign(&pin, &us, &issuers, &RECLAIM_CRL_SEED)
        .unwrap();
    let _ = VerifiedCrl::verify(&bytes, &pin, 100).unwrap();
    ReclaimCrl::new(pin, &bytes, 100, 100).unwrap()
}

fn setup_swap() -> (ExportSession, Session, LeasedVfs, Arc<FakeLease>, u32, u32) {
    let (mut server, mut client) = new_session();
    let lease = Arc::new(FakeLease::default());
    server.set_lease(lease.clone(), SRC, || 0);
    server.set_principal_uid(Some(uid(u64::from(UID))));
    server.set_reclaim_caller(caller());
    server.set_reclaim_epoch(EPOCH);
    server.set_reclaim_crl(reclaim_crl(&[], &[]));
    let mut vfs = LeasedVfs::new();
    vfs.add_file(b"rw", b"writer");
    vfs.add_file(b"ro", b"reader");
    attach(&mut client, &mut server, &mut vfs);

    assert!(matches!(walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"rw"), Msg::Rwalk { .. }));
    assert!(matches!(walk(&mut client, &mut server, &mut vfs, 3, 1, 3, b"ro"), Msg::Rwalk { .. }));
    assert!(matches!(open(&mut client, &mut server, &mut vfs, 4, 2, OWRITE as u8), Msg::Ropen { .. }));
    assert!(matches!(open(&mut client, &mut server, &mut vfs, 5, 3, OREAD as u8), Msg::Ropen { .. }));
    (server, client, vfs, lease, 2, 3)
}

#[test]
fn reclaim_live_swap_multi_fid_batch_commits_with_zero_revoke_and_preserved_generation() {
    let (mut server, mut client, mut vfs, lease, write_fid, read_fid) = setup_swap();
    let write_handle = server.fid_handle(write_fid).expect("the writer has a handle");
    let read_handle = server.fid_handle(read_fid).expect("the reader has a handle");
    assert_eq!(server.lease_generation(Q_WRITE), Some(7));
    assert_eq!(server.lease_generation(Q_READ), Some(5));
    let writes_before = lease.writes.load(Ordering::Relaxed);

    let raw = request(
        0xAABB_CCDD,
        &[
            entry(3, write_handle, VolatilityClass::Leased, LeaseMode::ExclusiveWrite, 7),
            entry(4, read_handle, VolatilityClass::Leased, LeaseMode::SharedRead, 5),
        ],
    );
    let reply = reclaim(&mut client, &mut server, &mut vfs, &raw);

    assert_eq!(reply.hdr.status, RECLAIM_STATUS_COMMITTED);
    assert_eq!(reply.hdr.committed_count, 2);
    assert_eq!(reply.hdr.first_failed_idx, 0);
    assert_eq!(reply.hdr.batch_nonce, 0xAABB_CCDD);
    assert_eq!(reply.hdr.server_epoch, EPOCH);
    assert_eq!(reply.results[0].granted_lease_mode, LeaseMode::ExclusiveWrite as u8);
    assert_eq!(reply.results[0].inherited_lease_gen, 7, "the writer keeps its lease generation");
    assert_eq!(reply.results[1].granted_lease_mode, LeaseMode::SharedRead as u8);
    assert_eq!(reply.results[1].inherited_lease_gen, 5, "the reader keeps its lease generation");
    assert_eq!(reply.results[0].active_handle.r#gen, write_handle.r#gen + 1);
    assert_eq!(reply.results[1].active_handle.r#gen, read_handle.r#gen + 1);
    assert_eq!(server.fid_owner(write_fid), Some(DST));
    assert_eq!(server.fid_owner(read_fid), Some(DST));
    assert_eq!(server.lease_generation(Q_WRITE), Some(7), "zero lease_generation bump");
    assert_eq!(server.lease_generation(Q_READ), Some(5), "zero lease_generation bump");
    assert_eq!(
        lease.writes.load(Ordering::Relaxed),
        writes_before,
        "the commit asks the broker for no new writer lease, so it emits no revokes"
    );
}

#[test]
fn reclaim_live_swap_tampered_proof_aborts_with_zero_fid_mutations() {
    let (mut server, mut client, mut vfs, _lease, write_fid, read_fid) = setup_swap();
    let write_handle = server.fid_handle(write_fid).expect("the writer has a handle");
    let read_handle = server.fid_handle(read_fid).expect("the reader has a handle");
    let mut raw = request(
        7,
        &[
            entry(3, write_handle, VolatilityClass::Leased, LeaseMode::ExclusiveWrite, 7),
            entry(4, read_handle, VolatilityClass::Leased, LeaseMode::SharedRead, 5),
        ],
    );
    raw[TreclaimBatchHdr::LEN - 1] ^= 0x01;

    let reply = reclaim(&mut client, &mut server, &mut vfs, &raw);

    assert_eq!(reply.hdr.status, RECLAIM_STATUS_ABORTED_VALIDATION);
    assert_eq!(reply.hdr.committed_count, 0);
    assert!(reply.results.is_empty());
    assert_eq!(server.fid_owner(write_fid), Some(SRC));
    assert_eq!(server.fid_owner(read_fid), Some(SRC));
    assert_eq!(server.fid_handle(write_fid), Some(write_handle));
    assert_eq!(server.fid_handle(read_fid), Some(read_handle));
    assert_eq!(server.lease_generation(Q_WRITE), Some(7));
    assert_eq!(server.lease_generation(Q_READ), Some(5));
}

#[test]
fn reclaim_live_swap_revoked_serial_aborts_with_zero_fid_mutations() {
    let (mut server, mut client, mut vfs, _lease, write_fid, read_fid) = setup_swap();
    let write_handle = server.fid_handle(write_fid).expect("the writer has a handle");
    let read_handle = server.fid_handle(read_fid).expect("the reader has a handle");
    server.set_reclaim_crl(reclaim_crl(&[caller().dst_cert_serial], &[]));

    let raw = request(
        8,
        &[
            entry(3, write_handle, VolatilityClass::Leased, LeaseMode::ExclusiveWrite, 7),
            entry(4, read_handle, VolatilityClass::Leased, LeaseMode::SharedRead, 5),
        ],
    );
    let reply = reclaim(&mut client, &mut server, &mut vfs, &raw);

    assert_eq!(reply.hdr.status, RECLAIM_STATUS_ABORTED_CRL);
    assert_eq!(reply.hdr.committed_count, 0);
    assert!(reply.results.is_empty());
    assert_eq!(server.fid_owner(write_fid), Some(SRC));
    assert_eq!(server.fid_owner(read_fid), Some(SRC));
    assert_eq!(server.fid_handle(write_fid), Some(write_handle));
    assert_eq!(server.fid_handle(read_fid), Some(read_handle));
    assert_eq!(server.lease_generation(Q_WRITE), Some(7));
    assert_eq!(server.lease_generation(Q_READ), Some(5));
}

#[test]
fn reclaim_live_swap_aborts_without_a_fresh_canonical_crl() {
    let (mut server, mut client) = new_session();
    let lease = Arc::new(FakeLease::default());
    server.set_lease(lease, SRC, || 0);
    server.set_principal_uid(Some(uid(u64::from(UID))));
    server.set_reclaim_caller(caller());
    server.set_reclaim_epoch(EPOCH);
    let mut vfs = LeasedVfs::new();
    vfs.add_file(b"rw", b"writer");
    attach(&mut client, &mut server, &mut vfs);
    assert!(matches!(walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"rw"), Msg::Rwalk { .. }));
    assert!(matches!(open(&mut client, &mut server, &mut vfs, 4, 2, OWRITE as u8), Msg::Ropen { .. }));
    let handle = server.fid_handle(2).expect("writer handle");
    let raw = request(77, &[entry(1, handle, VolatilityClass::Leased, LeaseMode::ExclusiveWrite, 7)]);
    let reply = reclaim(&mut client, &mut server, &mut vfs, &raw);
    assert_eq!(reply.hdr.status, RECLAIM_STATUS_ABORTED_CRL);
    assert_eq!(reply.hdr.committed_count, 0);
    assert_eq!(server.fid_owner(2), Some(SRC));
    assert_eq!(server.lease_generation(Q_WRITE), Some(7));
}

struct CountingControl(Arc<AtomicUsize>);

impl LeaseControl for CountingControl {
    fn send_revoke(&self, _tag: u16, _message: &Msg) -> Result<(), LeaseError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

#[test]
fn reclaim_live_swap_preserves_a_real_lease_hub_generation_without_a_revoke() {
    let hub = Arc::new(LeaseHub::new(
        LeaseTable::<BoxedStore<8>>::new(64).expect("the shared lease table builds"),
    ));
    let sent = Arc::new(AtomicUsize::new(0));
    hub.register(SRC, Arc::new(CountingControl(Arc::clone(&sent))));
    hub.register(DST, Arc::new(CountingControl(Arc::clone(&sent))));

    let (mut server, mut client) = new_session();
    server.set_lease(hub.clone(), SRC, || 0);
    server.set_principal_uid(Some(uid(u64::from(UID))));
    server.set_reclaim_caller(caller());
    server.set_reclaim_epoch(EPOCH);
    server.set_reclaim_crl(reclaim_crl(&[], &[]));
    let mut vfs = LeasedVfs::new();
    vfs.add_file(b"rw", b"writer");
    vfs.add_file(b"ro", b"reader");
    attach(&mut client, &mut server, &mut vfs);
    assert!(matches!(walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"rw"), Msg::Rwalk { .. }));
    assert!(matches!(walk(&mut client, &mut server, &mut vfs, 3, 1, 3, b"ro"), Msg::Rwalk { .. }));
    assert!(matches!(open(&mut client, &mut server, &mut vfs, 4, 2, OWRITE as u8), Msg::Ropen { .. }));
    assert!(matches!(open(&mut client, &mut server, &mut vfs, 5, 3, OREAD as u8), Msg::Ropen { .. }));

    let write_handle = server.fid_handle(2).expect("the writer has a handle");
    let read_handle = server.fid_handle(3).expect("the reader has a handle");
    let write_gen = hub.table().record(Q_WRITE).expect("the writer lease").lease_gen();
    let read_gen = hub.table().record(Q_READ).expect("the reader lease").lease_gen();
    assert_eq!(server.lease_generation(Q_WRITE), Some(write_gen));
    assert_eq!(server.lease_generation(Q_READ), Some(read_gen));

    let raw = request(
        0x5150,
        &[
            entry(6, write_handle, VolatilityClass::Leased, LeaseMode::ExclusiveWrite, write_gen),
            entry(7, read_handle, VolatilityClass::Leased, LeaseMode::SharedRead, read_gen),
        ],
    );
    let reply = reclaim(&mut client, &mut server, &mut vfs, &raw);
    assert_eq!(reply.hdr.status, RECLAIM_STATUS_COMMITTED);
    assert_eq!(reply.results[0].inherited_lease_gen, write_gen);
    assert_eq!(reply.results[1].inherited_lease_gen, read_gen);
    assert_eq!(hub.table().record(Q_WRITE).expect("writer lease").lease_gen(), write_gen);
    assert_eq!(hub.table().record(Q_READ).expect("reader lease").lease_gen(), read_gen);
    assert_eq!(sent.load(Ordering::Relaxed), 0, "the swap emits no Tlease_revoke");
}

#[test]
fn plain_treclaim_reclaims_a_known_handle_and_refuses_an_unknown_one() {
    let (mut server, mut client) = new_session();
    let mut vfs = SimpleVfs::new();
    attach(&mut client, &mut server, &mut vfs);
    let handle = server.fid_handle(1).expect("the attached root handle");
    let reply = one_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TRECLAIM,
        9,
        &Msg::Treclaim {
            old_handle: handle.to_wire(),
            target_epoch: EPOCH,
            client_token: [0u8; 32],
        },
    );
    match reply {
        Msg::Rreclaim { new_handle, recovery_status } => {
            assert_eq!(recovery_status, 0, "the same peer adopts its own handle");
            assert_eq!(&new_handle[..6], &handle.to_wire()[..6]);
            assert_eq!(u16::from_le_bytes([new_handle[6], new_handle[7]]), EPOCH);
        }
        other => panic!("a known plain Treclaim is adopted, got {other:?}"),
    }
    let reply = one_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TRECLAIM,
        10,
        &Msg::Treclaim {
            old_handle: [0x11; 8],
            target_epoch: EPOCH,
            client_token: [0u8; 32],
        },
    );
    match reply {
        Msg::Rreclaim { recovery_status, .. } => {
            assert_eq!(recovery_status, 2, "a handle this session never held is refused");
        }
        other => panic!("an unknown plain Treclaim is refused, got {other:?}"),
    }
}

fn sync_header_counts(policy: &mut DecodedPolicy) {
    policy.header.provider_count = policy.providers.len() as u32;
    policy.header.claim_count = policy.claims.len() as u32;
    policy.header.scope_count = policy.scopes.len() as u32;
    policy.header.rule_count = policy.scope_role_rules.len() as u32;
    policy.header.principal_count = policy.principals.len() as u32;
    policy.header.projection_count = policy.projections.len() as u32;
    policy.header.quota_profile_count = policy.quota.profiles.len() as u32;
    policy.header.quota_binding_count = policy.quota.bindings.len() as u32;
}

fn quota_v2_policy(seq: u64, override_quota: QuotaProfileId) -> DecodedPolicy {
    let mut base = rbac_policy(seq, false);
    const ANON_ROLE: u16 = 4;
    base.header.anon_role_id = Some(ANON_ROLE);
    base.header.anon_flags = 1;
    base.scope_role_rules.push(ScopeRuleEntry {
        scope_id: 0,
        role_id: ANON_ROLE,
        allow: PermMask::WALK.union(PermMask::READ),
        guard_deny: PermMask::EMPTY,
    });
    base.scope_role_rules.push(ScopeRuleEntry {
        scope_id: 1,
        role_id: ANON_ROLE,
        allow: PermMask::WALK.union(PermMask::READ),
        guard_deny: PermMask::EMPTY,
    });
    base.scope_role_rules.sort_by_key(|r| (r.scope_id, r.role_id));
    let custom = QuotaProfile {
        sustained_bps: 4 * 1024 * 1024,
        burst_bytes: 256 * 1024,
        max_iops: 80,
        max_stateful_fids: 12,
        qos_class: 1,
        flags: 0,
    };
    let quota = QuotaPolicy {
        profiles: vec![
            QuotaProfile::unlimited(),
            QuotaProfile::default_anon(),
            custom,
        ],
        bindings: vec![QuotaBinding {
            kind: QuotaBindingKind::PrincipalOverride,
            scope_present: true,
            scope_id: 1,
            provider_slot: 0,
            role_id: 0,
            principal_uid: 1001,
            quota_id: override_quota,
        }],
    };
    quota.validate().expect("quota tables validate");
    base.quota = quota;
    sync_header_counts(&mut base);
    base
}

fn quota_v2_policy_handle(seq: u64) -> RbacPolicyHandle {
    Arc::new(Lock::new(
        "rbac-v2-policy",
        quota_v2_policy(seq, QuotaProfileId(2)),
    ))
}

#[test]
fn rbac_v2_policy_caches_quota_metadata_with_verified_identity() {
    let (mut server, mut client) = new_session();
    let policy = quota_v2_policy_handle(7);
    server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    server.set_rbac_policy(Arc::clone(&policy));
    let granted = set(&[1, 2, 63, 64]);
    let identity = local_identity(1001, 7).with_granted_groups(granted);
    server.set_verified_identity(identity.clone()).expect("verified domain identity");
    let mut bad = identity.clone();
    bad.mapped_uid = Some(uid(9999));
    assert!(server.set_verified_identity(bad).is_err());
    assert_eq_groups(&server.verified_identity().unwrap().granted_groups);

    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", b"quota payload");
    attach(&mut client, &mut server, &mut vfs);
    assert!(matches!(
        walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"),
        Msg::Rwalk { .. }
    ));
    assert_eq!(server.fid_quota_id(2), Some(QuotaProfileId(2)));
    assert_eq!(
        server.fid_verified_identity(2).unwrap().mapped_uid,
        Some(uid(1001))
    );
    assert!(matches!(
        open(&mut client, &mut server, &mut vfs, 3, 2, OREAD as u8),
        Msg::Ropen { .. }
    ));
    assert_eq!(server.fid_quota_id(2), Some(QuotaProfileId(2)));
    match one_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        4,
        &Msg::Tread { fid: 2, offset: 0, count: 64 },
    ) {
        Msg::Rread { data } => assert_eq!(data, b"quota payload"),
        other => panic!("expected Rread, got {other:?}"),
    }
    assert_eq!(server.fid_quota_id(2), Some(QuotaProfileId(2)));
    assert_eq_groups(&server.fid_verified_identity(2).unwrap().granted_groups);
    {
        let node = LockNode::new();
        *policy.lock(&node) = quota_v2_policy(8, QuotaProfileId::DEFAULT_ANON);
    }
    match one_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        5,
        &Msg::Tread { fid: 2, offset: 0, count: 64 },
    ) {
        Msg::Rread { data } => assert_eq!(data, b"quota payload"),
        other => panic!("expected Rread after live quota swap, got {other:?}"),
    }
    assert_eq!(
        server.fid_quota_id(2),
        Some(QuotaProfileId::DEFAULT_ANON)
    );
}

#[test]
fn rbac_anonymous_uses_default_anon_quota() {
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    server.set_rbac_policy(quota_v2_policy_handle(7));
    server.set_principal_uid(None);
    server.set_anonymous_child(0).expect("anonymous child fixture");
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"pub", b"anon");
    attach(&mut client, &mut server, &mut vfs);
    assert!(matches!(
        walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"pub"),
        Msg::Rwalk { .. }
    ));
    assert_eq!(server.fid_quota_id(2), Some(QuotaProfileId::DEFAULT_ANON));
}

// ---------------------------------------------------------------------------
// M4.1 export quota enforcement, deferred pacing/flush, credit, and rebase
// ---------------------------------------------------------------------------

fn quota_v2_with_profile(seq: u64, profile: QuotaProfile) -> DecodedPolicy {
    let mut base = rbac_policy(seq, false);
    let quota = QuotaPolicy {
        profiles: vec![
            QuotaProfile::unlimited(),
            QuotaProfile::default_anon(),
            profile,
        ],
        bindings: vec![QuotaBinding {
            kind: QuotaBindingKind::PrincipalOverride,
            scope_present: true,
            scope_id: 1,
            provider_slot: 0,
            role_id: 0,
            principal_uid: 1001,
            quota_id: QuotaProfileId(2),
        }],
    };
    quota.validate().expect("quota tables validate");
    base.quota = quota;
    sync_header_counts(&mut base);
    base
}

fn quota_policy_with_profile(
    seq: u64,
    profile: r9_rbac::QuotaProfile,
) -> RbacPolicyHandle {
    Arc::new(Lock::new(
        "rbac-v2-policy",
        quota_v2_with_profile(seq, profile),
    ))
}

fn quota_profile(
    sustained_bps: u64,
    burst_bytes: u32,
    max_iops: u32,
    max_stateful_fids: u16,
) -> r9_rbac::QuotaProfile {
    r9_rbac::QuotaProfile {
        sustained_bps,
        burst_bytes,
        max_iops,
        max_stateful_fids,
        qos_class: 1,
        flags: 0,
    }
}

fn send_request_at(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    typ: u8,
    tag: u16,
    exts: &Exts<'_>,
    message: &Msg,
    now: u64,
) -> Vec<Msg> {
    let mut packet = client
        .seal(typ, tag, [0u8; 8], exts, &body(message), now)
        .expect("the client seals");
    let mut factotum = MockFactotum;
    let replies = server
        .handle_packet(&mut packet, vfs, now, &mut factotum)
        .expect("the server handles");
    let lane = match message {
        Msg::Tread { offset, count, .. }
            if *offset % port::chan::PAGE_LEN as u64 == 0
                && *count >= port::chan::PAGE_LEN as u32 =>
        {
            crypto::lane::MeshLane::BulkPage
        }
        _ => crypto::lane::MeshLane::Control,
    };
    let mut out = Vec::new();
    for mut reply in replies {
        let verified = client
            .open_lane(lane, Unverified::new(&mut reply, 8192).expect("reply frames"), now, true)
            .expect("client opens reply");
        out.push(
            msg::decode_body(verified.header().typ, verified.body()).expect("reply decodes"),
        );
    }
    out
}

fn one_rpc_at(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    typ: u8,
    tag: u16,
    exts: &Exts<'_>,
    message: &Msg,
    now: u64,
) -> Msg {
    send_request_at(client, server, vfs, typ, tag, exts, message, now)
        .into_iter()
        .next()
        .expect("one reply")
}

fn stream_rpc_at(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    handle: [u8; 8],
    stream_id: u32,
    flags: u16,
    offset: u64,
    count: u32,
    data: Vec<u8>,
    now: u64,
) -> (Msg, u32) {
    let mut factotum = MockFactotum;
    let request = Msg::Tstream { fid_handle: handle, stream_id, flags, offset, count, data };
    let mut packet = client
        .seal_lane(
            crypto::lane::MeshLane::BulkPage,
            wire::TSTREAM,
            7,
            handle,
            &Exts::default(),
            &body(&request),
            now,
        )
        .expect("client seals Tstream");
    let replies = server
        .handle_packet(&mut packet, vfs, now, &mut factotum)
        .expect("server handles Tstream");
    let mut reply = replies.into_iter().next().expect("one stream reply");
    let verified = client
        .open_lane(
            crypto::lane::MeshLane::BulkPage,
            Unverified::new(&mut reply, 8192).expect("stream reply frames"),
            now,
            true,
        )
        .expect("client opens stream reply");
    let exts = port::chan::tlv::parse(verified.header().ext_mask, verified.tlvs())
        .expect("stream reply TLVs");
    let credit = exts.stream_prio.map_or(0, |value| value & 0x3fff_ffff);
    let message =
        msg::decode_body(verified.header().typ, verified.body()).expect("stream reply decodes");
    (message, credit)
}

#[test]
fn quota_stateful_open_is_rejected_early_and_clunk_releases_fid_token() {
    let table = Arc::new(port::quota_enforcer::PrincipalMeterTable::new());
    let blocked = quota_policy_with_profile(7, quota_profile(1_000_000, 1_000_000, 100, 0));
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::clone(&table));
    server
        .set_verified_identity(port::quota_enforcer::VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7))
        .expect("verified identity");
    server.set_rbac_policy(Arc::clone(&blocked));
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", b"hello");
    attach(&mut client, &mut server, &mut vfs);
    assert!(matches!(
        walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"),
        Msg::Rwalk { .. }
    ));
    let reply = one_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TOPEN,
        3,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: OREAD as u8 },
        0,
    );
    match reply {
        Msg::Rerror { ename } => assert_eq!(ename, b"rbac stateful fid quota exceeded"),
        other => panic!("expected stateful quota Rerror, got {other:?}"),
    }
    assert_eq!(vfs.open_format_of(2), None, "quota rejected before vfs.open");
    let identity = port::quota_enforcer::VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7);
    let scales = ds::gcra::ClassFeedbackScales::nominal();
    assert_eq!(table.snapshot(&identity, &scales, 0).unwrap().open_fids, 0);

    {
        let node = LockNode::new();
        *blocked.lock(&node) =
            quota_v2_with_profile(8, quota_profile(1_000_000, 1_000_000, 100, 2));
    }
    let reply = one_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TOPEN,
        4,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: OREAD as u8 },
        0,
    );
    assert!(matches!(reply, Msg::Ropen { .. }));
    assert_eq!(table.snapshot(&identity, &scales, 0).unwrap().open_fids, 1);
    assert!(matches!(
        one_rpc_at(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TCLUNK,
            5,
            &Exts::default(),
            &Msg::Tclunk { fid: 2 },
            0,
        ),
        Msg::Rclunk
    ));
    assert_eq!(table.snapshot(&identity, &scales, 0).unwrap().open_fids, 0);
}

#[test]
fn quota_short_read_refunds_unused_bytes_exactly_once() {
    let table = Arc::new(port::quota_enforcer::PrincipalMeterTable::new());
    let policy = quota_policy_with_profile(7, quota_profile(1_000_000, 1_000_000, 100, 10));
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::clone(&table));
    server
        .set_verified_identity(port::quota_enforcer::VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7))
        .unwrap();
    server.set_rbac_policy(policy);
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", &[b'x'; 50]);
    attach(&mut client, &mut server, &mut vfs);
    assert!(matches!(
        walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"),
        Msg::Rwalk { .. }
    ));
    assert!(matches!(
        one_rpc_at(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TOPEN,
            3,
            &Exts::default(),
            &Msg::Topen { fid: 2, mode: OREAD as u8 },
            0,
        ),
        Msg::Ropen { .. }
    ));
    match one_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        4,
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 8000 },
        0,
    ) {
        Msg::Rread { data } => assert_eq!(data.len(), 50),
        other => panic!("expected short Rread, got {other:?}"),
    }
    let identity = port::quota_enforcer::VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7);
    let scales = ds::gcra::ClassFeedbackScales::nominal();
    assert_eq!(
        table.snapshot(&identity, &scales, 0).unwrap().byte_tat_ns,
        50_000,
        "8000 requested bytes are reconciled to the 50 emitted bytes"
    );
}

#[test]
fn quota_deferred_pacing_replies_once_and_flush_cancels_exactly_once() {
    let table = Arc::new(port::quota_enforcer::PrincipalMeterTable::new());
    let cap = wire::data_capacity_with_manifest(8192, wire::RREAD, false, false);
    let profile = quota_profile(cap as u64, cap, 100, 10);
    let policy = quota_policy_with_profile(7, profile);
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::clone(&table));
    server
        .set_verified_identity(port::quota_enforcer::VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7))
        .unwrap();
    server.set_rbac_policy(Arc::clone(&policy));
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", &vec![b'z'; 20_000]);
    attach(&mut client, &mut server, &mut vfs);
    assert!(matches!(
        walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"),
        Msg::Rwalk { .. }
    ));
    assert!(matches!(
        one_rpc_at(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TOPEN,
            3,
            &Exts::default(),
            &Msg::Topen { fid: 2, mode: OREAD as u8 },
            0,
        ),
        Msg::Ropen { .. }
    ));
    match one_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        4,
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: cap },
        0,
    ) {
        Msg::Rread { data } => assert_eq!(data.len(), cap as usize),
        other => panic!("expected burst-filling Rread, got {other:?}"),
    }
    let identity = port::quota_enforcer::VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7);
    let scales = ds::gcra::ClassFeedbackScales::nominal();
    let before_pace = table.snapshot(&identity, &scales, 0).unwrap().byte_tat_ns;

    let deadline = Exts { deadline: Some(100_000_000), ..Exts::default() };
    let paced = send_request_at(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        5,
        &deadline,
        &Msg::Tread { fid: 2, offset: 0, count: 100 },
        0,
    );
    assert!(paced.is_empty(), "paced request has no immediate reply");
    assert_eq!(server.deferred_len(), 1);
    assert!(server.poll_deferred(&mut vfs, 0).unwrap().is_empty());
    let mut replies = server.poll_deferred(&mut vfs, 20).expect("deferred timer");
    assert_eq!(replies.len(), 1);
    let mut packet = replies.pop().unwrap();
    let verified = client
        .open(Unverified::new(&mut packet, 8192).unwrap(), 20)
        .unwrap();
    match msg::decode_body(verified.header().typ, verified.body()).unwrap() {
        Msg::Rread { data } => assert_eq!(data.len(), 100),
        other => panic!("expected deferred Rread, got {other:?}"),
    }
    assert_eq!(server.deferred_len(), 0);
    assert!(server.poll_deferred(&mut vfs, 40).unwrap().is_empty(), "exact-once reply");

    // Flush a second paced request: Rflush immediately, no original reply later,
    // and the reserved debt is rolled back.
    let before_flush = table.snapshot(&identity, &scales, 20).unwrap().byte_tat_ns;
    let paced = send_request_at(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        6,
        &deadline,
        &Msg::Tread { fid: 2, offset: 0, count: 100 },
        20,
    );
    assert!(paced.is_empty());
    assert_eq!(server.deferred_len(), 1);
    let flush_reply = one_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TFLUSH,
        7,
        &Exts::default(),
        &Msg::Tflush { oldtag: 6 },
        20,
    );
    assert!(matches!(flush_reply, Msg::Rflush));
    assert_eq!(server.deferred_len(), 0);
    assert_eq!(
        table.snapshot(&identity, &scales, 20).unwrap().byte_tat_ns,
        before_flush,
        "flush cancels the paced reservation"
    );
    assert!(
        server.poll_deferred(&mut vfs, 100).unwrap().is_empty(),
        "flushed request never replies later"
    );
    let _ = before_pace;
}

#[test]
fn quota_stream_credit_replaces_exactly_and_zero_to_positive_wakes() {
    let table = Arc::new(port::quota_enforcer::PrincipalMeterTable::new());
    let policy = quota_policy_with_profile(7, quota_profile(1_000_000, 1000, 100, 10));
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::clone(&table));
    server
        .set_verified_identity(port::quota_enforcer::VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7))
        .unwrap();
    server.set_rbac_policy(Arc::clone(&policy));
    let mut vfs = SimpleVfs::new();
    let file = vfs.add_file(b"hello", &vec![b's'; 4096]);
    attach(&mut client, &mut server, &mut vfs);
    assert!(matches!(
        walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"),
        Msg::Rwalk { .. }
    ));
    assert!(matches!(
        one_rpc_at(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TOPEN,
            3,
            &Exts::default(),
            &Msg::Topen { fid: 2, mode: OREAD as u8 },
            0,
        ),
        Msg::Ropen { .. }
    ));
    let handle = server.fid_handle(2).expect("stream fid handle").to_wire();
    assert_eq!(file.path, 2);

    let (reply, credit) = stream_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        handle,
        7,
        msg::STREAM_OPEN_READ,
        0,
        0,
        Vec::new(),
        0,
    );
    assert!(matches!(reply, Msg::Rstream { .. }));
    assert_eq!(credit, 1000, "quota burst ceiling installs as replacement credit");

    {
        let node = LockNode::new();
        *policy.lock(&node) = quota_v2_with_profile(8, quota_profile(1_000_000, 0, 100, 10));
    }
    let (reply, credit) = stream_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        handle,
        7,
        msg::STREAM_CREDIT,
        0,
        100,
        Vec::new(),
        0,
    );
    assert!(matches!(reply, Msg::Rstream { .. }));
    assert_eq!(credit, 0, "zero burst yields zero credit, never an implicit 4 KiB window");

    {
        let node = LockNode::new();
        *policy.lock(&node) = quota_v2_with_profile(9, quota_profile(1_000_000, 1500, 100, 10));
    }
    let (reply, credit) = stream_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        handle,
        7,
        msg::STREAM_CREDIT,
        0,
        0,
        Vec::new(),
        0,
    );
    assert!(matches!(reply, Msg::Rstream { .. }));
    assert_eq!(credit, 1500);
    assert!(
        server.stream_credit_wakeups() > 0,
        "installing positive credit after zero wakes blocked senders"
    );
}

#[test]
fn quota_live_rate_change_rebases_debt_without_resetting_it() {
    let table = Arc::new(port::quota_enforcer::PrincipalMeterTable::new());
    let cap = wire::data_capacity_with_manifest(8192, wire::RREAD, false, false);
    let policy = quota_policy_with_profile(7, quota_profile(cap as u64, cap, 100, 10));
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::clone(&table));
    server
        .set_verified_identity(port::quota_enforcer::VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7))
        .unwrap();
    server.set_rbac_policy(Arc::clone(&policy));
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", &vec![b'r'; 20_000]);
    attach(&mut client, &mut server, &mut vfs);
    assert!(matches!(
        walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"),
        Msg::Rwalk { .. }
    ));
    assert!(matches!(
        one_rpc_at(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TOPEN,
            3,
            &Exts::default(),
            &Msg::Topen { fid: 2, mode: OREAD as u8 },
            0,
        ),
        Msg::Ropen { .. }
    ));
    assert!(matches!(
        one_rpc_at(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TREAD,
            4,
            &Exts::default(),
            &Msg::Tread { fid: 2, offset: 0, count: cap },
            0,
        ),
        Msg::Rread { .. }
    ));
    let identity = port::quota_enforcer::VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7);
    let scales = ds::gcra::ClassFeedbackScales::nominal();
    let old_tat = table.snapshot(&identity, &scales, 0).unwrap().byte_tat_ns;
    {
        let node = LockNode::new();
        *policy.lock(&node) =
            quota_v2_with_profile(8, quota_profile((cap / 2) as u64, cap, 100, 10));
    }
    let deadline = Exts { deadline: Some(100_000_000), ..Exts::default() };
    let paced = send_request_at(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        5,
        &deadline,
        &Msg::Tread { fid: 2, offset: 0, count: 100 },
        0,
    );
    assert!(paced.is_empty(), "reduced rate paces the next read");
    let new_tat = table.snapshot(&identity, &scales, 0).unwrap().byte_tat_ns;
    assert!(new_tat > old_tat, "debt is rebased, not reset, on live rate change");
    let flushed = one_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TFLUSH,
        6,
        &Exts::default(),
        &Msg::Tflush { oldtag: 5 },
        0,
    );
    assert!(matches!(flushed, Msg::Rflush));
}

#[test]
fn quota_failed_write_rolls_back_byte_reservation() {
    let table = Arc::new(port::quota_enforcer::PrincipalMeterTable::new());
    let policy = quota_policy_with_profile(7, quota_profile(1_000_000, 1_000_000, 100, 10));
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::clone(&table));
    server
        .set_verified_identity(port::quota_enforcer::VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7))
        .unwrap();
    server.set_rbac_policy(policy);
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", b"seed");
    attach(&mut client, &mut server, &mut vfs);
    assert!(matches!(
        walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"),
        Msg::Rwalk { .. }
    ));
    assert!(matches!(
        one_rpc_at(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TOPEN,
            3,
            &Exts::default(),
            &Msg::Topen { fid: 2, mode: ORDWR as u8 },
            0,
        ),
        Msg::Ropen { .. }
    ));
    let identity = port::quota_enforcer::VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7);
    let scales = ds::gcra::ClassFeedbackScales::nominal();
    let before = table.snapshot(&identity, &scales, 0).unwrap().byte_tat_ns;
    let reply = one_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWRITE,
        4,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: u64::MAX, data: vec![b'x'; 100] },
        0,
    );
    assert!(matches!(reply, Msg::Rerror { .. }), "overflowing write fails");
    assert_eq!(
        table.snapshot(&identity, &scales, 0).unwrap().byte_tat_ns,
        before,
        "failed dispatch rolls back the reserved byte debt"
    );
}

#[test]
fn quota_deferred_table_is_bounded_at_sixty_four() {
    let table = Arc::new(port::quota_enforcer::PrincipalMeterTable::new());
    let cap = wire::data_capacity_with_manifest(8192, wire::RREAD, false, false);
    let policy = quota_policy_with_profile(7, quota_profile(cap as u64, cap, 100, 10));
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::clone(&table));
    server
        .set_verified_identity(port::quota_enforcer::VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7))
        .unwrap();
    server.set_rbac_policy(policy);
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", &vec![b'q'; 20_000]);
    attach(&mut client, &mut server, &mut vfs);
    assert!(matches!(
        walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"),
        Msg::Rwalk { .. }
    ));
    assert!(matches!(
        one_rpc_at(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TOPEN,
            3,
            &Exts::default(),
            &Msg::Topen { fid: 2, mode: OREAD as u8 },
            0,
        ),
        Msg::Ropen { .. }
    ));
    assert!(matches!(
        one_rpc_at(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TREAD,
            4,
            &Exts::default(),
            &Msg::Tread { fid: 2, offset: 0, count: cap },
            0,
        ),
        Msg::Rread { .. }
    ));
    let deadline = Exts { deadline: Some(100_000_000), ..Exts::default() };
    for index in 0..port::exportfs::MAX_DEFERRED_REQUESTS {
        let tag = 100 + index as u16;
        let replies = send_request_at(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TREAD,
            tag,
            &deadline,
            &Msg::Tread { fid: 2, offset: 0, count: 1 },
            0,
        );
        assert!(replies.is_empty(), "deferred entry {index} is queued");
    }
    assert_eq!(server.deferred_len(), port::exportfs::MAX_DEFERRED_REQUESTS);
    let overflow = one_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        200,
        &deadline,
        &Msg::Tread { fid: 2, offset: 0, count: 1 },
        0,
    );
    match overflow {
        Msg::Rerror { ename } => assert_eq!(ename, b"quota deferred table full"),
        other => panic!("expected bounded deferred rejection, got {other:?}"),
    }
    assert_eq!(server.deferred_len(), port::exportfs::MAX_DEFERRED_REQUESTS);
    server.cancel_deferred(0);
    assert_eq!(server.deferred_len(), 0);
}

#[test]
fn quota_deferred_stream_read_replies_once_after_due() {
    let table = Arc::new(port::quota_enforcer::PrincipalMeterTable::new());
    let cap = wire::data_capacity_with_manifest(8192, wire::RSTREAM, false, false)
        .min((8 * port::chan::PAGE_LEN) as u32);
    let policy = quota_policy_with_profile(7, quota_profile(cap as u64, cap, 100, 10));
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::clone(&table));
    server
        .set_verified_identity(port::quota_enforcer::VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7))
        .unwrap();
    server.set_rbac_policy(policy);
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", &vec![b'w'; 20_000]);
    attach(&mut client, &mut server, &mut vfs);
    assert!(matches!(
        walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"),
        Msg::Rwalk { .. }
    ));
    assert!(matches!(
        one_rpc_at(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TOPEN,
            3,
            &Exts::default(),
            &Msg::Topen { fid: 2, mode: OREAD as u8 },
            0,
        ),
        Msg::Ropen { .. }
    ));
    let handle = server.fid_handle(2).unwrap().to_wire();
    let (reply, credit) = stream_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        handle,
        7,
        msg::STREAM_OPEN_READ,
        0,
        0,
        Vec::new(),
        0,
    );
    assert!(matches!(reply, Msg::Rstream { .. }));
    assert_eq!(credit, cap);
    let (first, _) = stream_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        handle,
        7,
        msg::STREAM_OPEN_READ | msg::STREAM_DATA,
        0,
        cap,
        Vec::new(),
        0,
    );
    assert!(matches!(first, Msg::Rstream { .. }));
    let paced = server
        .handle_packet(
            &mut client
                .seal_lane(
                    crypto::lane::MeshLane::BulkPage,
                    wire::TSTREAM,
                    8,
                    handle,
                    &Exts { deadline: Some(100_000_000), ..Exts::default() },
                    &body(&Msg::Tstream {
                        fid_handle: handle,
                        stream_id: 7,
                        flags: msg::STREAM_OPEN_READ | msg::STREAM_DATA,
                        offset: cap as u64,
                        count: 100,
                        data: Vec::new(),
                    }),
                    0,
                )
                .unwrap(),
            &mut vfs,
            0,
            &mut MockFactotum,
        )
        .unwrap();
    assert!(paced.is_empty());
    assert_eq!(server.deferred_len(), 1);
    let mut replies = server.poll_deferred(&mut vfs, 20).expect("stream deferred timer");
    assert_eq!(replies.len(), 1);
    let mut packet = replies.pop().unwrap();
    let verified = client
        .open_lane(
            crypto::lane::MeshLane::BulkPage,
            Unverified::new(&mut packet, 8192).unwrap(),
            20,
            true,
        )
        .unwrap();
    assert!(matches!(
        msg::decode_body(verified.header().typ, verified.body()).unwrap(),
        Msg::Rstream { data, .. } if data.len() == 100
    ));
    assert_eq!(server.deferred_len(), 0);
    assert!(server.poll_deferred(&mut vfs, 40).unwrap().is_empty());
}



#[test]
fn heavy_congestion_defers_bulk_refuses_at_bound_and_control_progresses() {
    let mut profile = quota_profile(1_000_000, 100_000, 100, 4);
    profile.flags = 4; // DENY_BULK_ON_CONGESTION
    let policy = quota_policy_with_profile(7, profile);
    let (mut server, mut client) = new_session();
    server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    server.set_rbac_policy(policy);
    server.set_verified_identity(local_identity(1001, 7)).expect("verified");
    let heavy = ds::gcra::ClassFeedbackScales {
        base_fp10: [1024, 665, 256, 51],
        elastic_fp10: [1024, 665, 256, 51],
        heavy_congestion: true,
        regime: ds::gcra::CongestionRegime::HeavyCongestion,
    };
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", &vec![b'x'; 4096]);
    attach(&mut client, &mut server, &mut vfs);
    assert!(matches!(
        walk(&mut client, &mut server, &mut vfs, 2, 1, 2, b"hello"),
        Msg::Rwalk { .. }
    ));
    let opened = open(&mut client, &mut server, &mut vfs, 3, 2, OREAD as u8);
    assert!(matches!(opened, Msg::Ropen { .. }), "open reply: {opened:?}");
    server.set_quota_scales(heavy);
    let handle = server.fid_handle(2).expect("fid handle").to_wire();
    let request = Msg::Tstream {
        fid_handle: handle,
        stream_id: 0x5151,
        flags: msg::STREAM_OPEN_READ,
        offset: 0,
        count: 0,
        data: Vec::new(),
    };
    let mut packet = client
        .seal_lane(
            crypto::lane::MeshLane::BulkPage,
            wire::TSTREAM,
            7,
            handle,
            &Exts::default(),
            &body(&request),
            0,
        )
        .expect("seal Tstream open");
    let replies = server
        .handle_packet(&mut packet, &mut vfs, 0, &mut MockFactotum)
        .expect("Tstream handled");
    assert!(replies.is_empty(), "heavy anonymous bulk defers instead of failing now");
    assert_eq!(server.deferred_len(), 1);
    // Control remains unshaped while bulk is deferred.
    assert!(matches!(
        one_rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TFLUSH,
            8,
            &Msg::Tflush { oldtag: 999 },
        ),
        Msg::Rflush
    ));
    let frames = server.poll_deferred(&mut vfs, 1000).expect("poll deferred");
    assert_eq!(frames.len(), 1);
    let mut frame = frames.into_iter().next().unwrap();
    let verified = client
        .open_lane(
            crypto::lane::MeshLane::BulkPage,
            Unverified::new(&mut frame, 8192).expect("deferred reply frames"),
            1000,
            true,
        )
        .expect("deferred reply opens");
    match msg::decode_body(verified.header().typ, verified.body()).expect("reply decodes") {
        Msg::Rerror { ename } => assert_eq!(
            ename,
            b"link congested: scavenger bulk stream deferred"
        ),
        other => panic!("expected congestion refusal, got {other:?}"),
    }
    assert_eq!(server.deferred_len(), 0);

    // Nominal feedback lets a new bulk open proceed with credit.
    server.set_quota_scales(ds::gcra::ClassFeedbackScales::nominal());
    let (reply, credit) = stream_rpc_at(
        &mut client,
        &mut server,
        &mut vfs,
        handle,
        0x5152,
        msg::STREAM_OPEN_READ,
        0,
        0,
        Vec::new(),
        0,
    );
    assert!(matches!(reply, Msg::Rstream { .. }));
    assert!(credit > 0);
}

#[test]
fn plain_reclaim_after_adoption_requires_the_fresh_capability_token() {
    let (mut server, mut client) = new_session_with(8, [0x11; 32]);
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"file", b"contents");
    let mut attach = client
        .seal(
            wire::TATTACH,
            1,
            [0u8; 8],
            &Exts::default(),
            &body(&Msg::Tattach {
                fid: 1,
                afid: 0,
                uname: b"glenda".to_vec(),
                aname: Vec::new(),
            }),
            0,
        )
        .expect("client seals attach");
    let mut replies =
        server.handle_packet(&mut attach, &mut vfs, 0, &mut MockFactotum).expect("attach handled");
    let mut reply = replies.pop().expect("attach reply");
    let verified = client
        .open(Unverified::new(&mut reply, 8192).expect("attach reply frames"), 0)
        .expect("attach reply opens");
    let old_handle = verified.header().fid_handle;
    assert_eq!(
        StatefulHandle::from_wire(&old_handle).expect("stateful handle").epoch,
        8,
        "the original handle carries the original epoch"
    );
    assert_eq!(server.cap_token(), [0x11; 32]);

    let (fresh_server, mut fresh_client) = new_session_with(9, [0x22; 32]);
    server.adopt_transport(fresh_server).expect("adopted transport");
    assert_eq!(server.cap_token(), [0x22; 32], "adoption binds the fresh handshake token");

    let mut reclaim = |client: &mut Session,
                   server: &mut ExportSession,
                   token: [u8; 32],
                   tag: u16|
     -> Msg {
        let mut body = Vec::with_capacity(42);
        body.extend_from_slice(&old_handle);
        body.extend_from_slice(&9u16.to_le_bytes());
        body.extend_from_slice(&token);
        let mut packet = client
            .seal(wire::TRECLAIM, tag, [0u8; 8], &Exts::default(), &body, 0)
            .expect("client seals reclaim");
        let mut replies = server
            .handle_packet(&mut packet, &mut vfs, 0, &mut MockFactotum)
            .expect("reclaim handled");
        let mut reply = replies.pop().expect("reclaim reply");
        let verified = client
            .open(Unverified::new(&mut reply, 8192).expect("reclaim reply frames"), 0)
            .expect("reclaim reply opens");
        assert_eq!(verified.header().typ, wire::RRECLAIM);
        msg::decode_body(wire::RRECLAIM, verified.body()).expect("reclaim reply decodes")
    };

    match reclaim(&mut fresh_client, &mut server, [0x11; 32], 2) {
        Msg::Rreclaim { recovery_status, .. } => {
            assert_eq!(recovery_status, 1, "the pre-adoption token is refused")
        }
        other => panic!("expected Rreclaim, got {other:?}"),
    }
    match reclaim(&mut fresh_client, &mut server, [0x22; 32], 3) {
        Msg::Rreclaim { new_handle, recovery_status } => {
            assert_eq!(recovery_status, 0, "the fresh handshake token reclaims the fid");
            assert_eq!(
                StatefulHandle::from_wire(&new_handle).expect("reclaimed handle").epoch,
                9,
                "the reclaimed handle carries the new epoch"
            );
        }
        other => panic!("expected Rreclaim, got {other:?}"),
    }
}
