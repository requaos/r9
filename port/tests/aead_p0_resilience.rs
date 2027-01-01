//! P0 resilience gate pins (locked specification §2, §3.1–3.5, §6.2, §10).
//!
//! These are RED pins for the common protocol foundations: exact lease
//! callback bodies, version feature-tail negotiation and mount policy,
//! detailed ingress rejection outcomes, the asynchronous idle callback pump,
//! and the timer/feature-registry primitives.

mod common;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use crypto::key::Key;
use crypto::lane::MeshLane;
use port::callback::{CallbackError, CallbackKind, PendingCallbacks};
use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts};
use port::chan::transport::{Closed, Handshake, Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::{IngressReject, IngressStage, NOTAG, VERSION_AEAD};
use port::devmnt::{
    self, ClientBootstrapDriver, Dialect, FactotumRpcChan, Mnt, MntAuthError, MntIo, Negotiated,
};
use port::exportfs::{DialectDecision, ExportSession, ServerBootstrapDriver, SimpleVfs};
use port::features::{
    FEAT_BURST_FENCED_WRITES, FEAT_DATAGRAM_WINDOW, FEAT_KNOWN, FEAT_MULTIPATH, FEAT_OPERATION_ID,
    FEAT_PAGE_MANIFEST, FEAT_RAS_CALLBACKS, FEAT_SACK_NACK, FeaturePolicy, FeaturePolicyError,
    IMPLEMENTED_FEATURES,
    ServerFeaturePolicy, dependency_closure, negotiate, prerequisites_satisfied,
};

const SECRET: [u8; 32] = [0x55; 32];
const MSIZE: u32 = 8192;

// ---------------------------------------------------------------------------
// Little-endian wire helpers (written from the locked layouts, not the codec)
// ---------------------------------------------------------------------------

fn pu16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn pu32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn pu64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn pstr(out: &mut Vec<u8>, s: &[u8]) {
    pu16(out, s.len() as u16);
    out.extend_from_slice(s);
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

fn tlease_body(
    qid_path: u64,
    lease_gen: u64,
    target_mode: u8,
    num_blocks: u32,
    ranges: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    pu64(&mut out, qid_path);
    pu64(&mut out, lease_gen);
    out.push(target_mode);
    pu32(&mut out, num_blocks);
    out.extend_from_slice(ranges);
    out
}

fn rlease_ack_body(qid_path: u64, lease_gen: u64, client_status: u8) -> Vec<u8> {
    let mut out = Vec::new();
    pu64(&mut out, qid_path);
    pu64(&mut out, lease_gen);
    out.push(client_status);
    out
}

fn tversion_body(msize: u32, version: &[u8], mask: Option<u32>) -> Vec<u8> {
    let mut out = Vec::new();
    pu32(&mut out, msize);
    pstr(&mut out, version);
    if let Some(mask) = mask {
        pu32(&mut out, mask);
    }
    out
}

fn rversion_body(msize: u32, version: &[u8], epoch: Option<u16>, mask: Option<u32>) -> Vec<u8> {
    let mut out = Vec::new();
    pu32(&mut out, msize);
    pstr(&mut out, version);
    if let Some(epoch) = epoch {
        pu16(&mut out, epoch);
    }
    if let Some(mask) = mask {
        assert!(epoch.is_some(), "a feature mask requires the epoch tail");
        pu32(&mut out, mask);
    }
    out
}

fn rversion_tail(body: &[u8]) -> &[u8] {
    assert!(body.len() >= 6, "Rversion carries msize and a version string");
    let vlen = u16::from_le_bytes([body[4], body[5]]) as usize;
    let tail_at = 6 + vlen;
    assert!(body.len() >= tail_at, "Rversion version string is bounded");
    &body[tail_at..]
}

// ---------------------------------------------------------------------------
// Shared bootstrap fixtures
// ---------------------------------------------------------------------------

struct MockFactotum;

impl FactotumRpcChan for MockFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(b"server exchange bytes".to_vec())
    }
    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(Key::from_bytes(SECRET))
    }
}

fn feature_exchange(
    server: &mut ServerBootstrapDriver,
    factotum: &mut MockFactotum,
    feature_mask: Option<u32>,
) -> (ExportSession, Session, Vec<u8>) {
    feature_exchange_config(server, factotum, feature_mask, TransportConfig::default())
}

fn feature_exchange_config(
    server: &mut ServerBootstrapDriver,
    factotum: &mut MockFactotum,
    feature_mask: Option<u32>,
    config: TransportConfig,
) -> (ExportSession, Session, Vec<u8>) {
    let mut client = ClientBootstrapDriver::new(Role::Client, config);
    let tversion = frame(
        wire::TVERSION,
        NOTAG,
        &body(&Msg::Tversion { msize: MSIZE, version: VERSION_AEAD.to_vec(), feature_mask }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) =
        server.on_plain_frame(&tversion, factotum).expect("the server answers Tversion");
    match decision {
        Some(DialectDecision::NativeAead { negotiated_msize }) => {
            assert_eq!(negotiated_msize, MSIZE)
        }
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
    let client_session = client.finish(secret);
    (session, client_session, rversion)
}

fn prove_sealed_attach(client: &mut Session, server: &mut ExportSession) {
    let mut factotum = MockFactotum;
    let mut vfs = SimpleVfs::new();
    let attach = Msg::Tattach { fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() };
    let mut packet = client
        .seal(wire::TATTACH, 1, [0u8; 8], &Exts::default(), &body(&attach), 0)
        .expect("the client seals Tattach");
    let replies = server
        .handle_packet(&mut packet, &mut vfs, 0, &mut factotum)
        .expect("the server handles Tattach");
    let mut reply = replies.into_iter().next().expect("the server replies");
    let verified = client
        .open(Unverified::new(&mut reply, MSIZE).expect("the reply frames"), 0)
        .expect("the client opens Rattach");
    assert!(
        matches!(
            msg::decode_body(verified.header().typ, verified.body()).expect("Rattach decodes"),
            Msg::Rattach { .. }
        ),
        "the feature-negotiated transcript still derives matching keys"
    );
}

// ---------------------------------------------------------------------------
// P0.1: exact lease callback bodies
// ---------------------------------------------------------------------------

#[test]
fn aead_lease_callback_wire_exact_lengths() {
    const QID: u64 = 0x0102_0304_0506_0708;
    const GEN: u64 = 0x1112_1314_1516_1718;

    let valid_cases = [
        (0u32, Vec::<u8>::new()),
        (1u32, vec![0, 0, 0, 0, 1, 0, 0, 0]),
        (2u32, vec![0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]),
    ];
    for (num_blocks, ranges) in valid_cases {
        let message = Msg::TleaseRevoke {
            qid_path: QID,
            lease_gen: GEN,
            target_mode: 2,
            num_blocks,
            block_ranges: ranges.clone(),
        };
        let encoded = body(&message);
        let expected = tlease_body(QID, GEN, 2, num_blocks, &ranges);
        assert_eq!(encoded.len(), 21 + num_blocks as usize * 8);
        assert_eq!(encoded, expected, "Tlease_revoke encodes its exact fields");
        assert_eq!(
            msg::decode_body(wire::TLEASE_REVOKE, &expected).expect("valid Tlease_revoke decodes"),
            message
        );
        assert_eq!(
            msg::decode_body(wire::TLEASE_REVOKE, &encoded).expect("encoded body decodes"),
            message
        );
    }

    // Malformed decoder inputs: truncated fixed header, range-count mismatch
    // (short and long), truncated range, trailing bytes, and overflows.
    let good_one = tlease_body(QID, GEN, 2, 1, &[0; 8]);
    let bad_decodes: Vec<(&str, Vec<u8>)> = vec![
        ("truncated header", good_one[..20].to_vec()),
        ("short range list", tlease_body(QID, GEN, 2, 2, &[0; 8])),
        ("long range list", tlease_body(QID, GEN, 2, 1, &[0; 16])),
        ("truncated range", tlease_body(QID, GEN, 2, 1, &[0; 7])),
        ("trailing byte", tlease_body(QID, GEN, 2, 1, &[0; 9])),
        ("trailing after zero", tlease_body(QID, GEN, 2, 0, &[0])),
        ("truncated two ranges", tlease_body(QID, GEN, 2, 2, &[0; 15])),
        ("overflow u32::MAX", tlease_body(QID, GEN, 2, u32::MAX, &[0; 8])),
        ("overflow multiply", tlease_body(QID, GEN, 2, 0x2000_0000, &[])),
    ];
    for (name, bytes) in &bad_decodes {
        assert!(
            msg::decode_body(wire::TLEASE_REVOKE, bytes).is_err(),
            "Tlease_revoke decoder rejects {name}"
        );
    }

    // The encoder must not emit a body whose range length disagrees.
    let bad_encodes: Vec<(&str, u32, Vec<u8>)> = vec![
        ("short range list", 2, vec![0; 8]),
        ("long range list", 1, vec![0; 16]),
        ("trailing byte", 1, vec![0; 9]),
        ("trailing after zero", 0, vec![0]),
        ("truncated range", 2, vec![0; 15]),
        ("overflow u32::MAX", u32::MAX, vec![0; 8]),
        ("overflow multiply", 0x2000_0000, Vec::new()),
    ];
    for (name, num_blocks, ranges) in bad_encodes {
        let bad = Msg::TleaseRevoke {
            qid_path: QID,
            lease_gen: GEN,
            target_mode: 2,
            num_blocks,
            block_ranges: ranges,
        };
        let mut out = Vec::new();
        assert!(msg::encode_body(&bad, &mut out).is_err(), "Tlease_revoke encoder rejects {name}");
    }

    // Rlease_ack is the exact 17-byte body qid_path[8] lease_gen[8] status[1].
    for status in [0u8, 1, 2] {
        let ack = Msg::RleaseAck { qid_path: QID, lease_gen: GEN, client_status: status };
        let bytes = body(&ack);
        let expected = rlease_ack_body(QID, GEN, status);
        assert_eq!(bytes.len(), 17, "Rlease_ack body is exactly 17 bytes");
        assert_eq!(bytes, expected);
        assert_eq!(
            msg::decode_body(wire::RLEASE_ACK, &expected).expect("17-byte Rlease_ack decodes"),
            ack
        );
    }

    let ack = rlease_ack_body(QID, GEN, 0);
    assert!(
        msg::decode_body(wire::RLEASE_ACK, &ack[..16]).is_err(),
        "truncated status byte rejected"
    );
    assert!(
        msg::decode_body(wire::RLEASE_ACK, &ack[..12]).is_err(),
        "truncated generation rejected"
    );
    let mut trailing = ack.clone();
    trailing.push(0);
    assert!(
        msg::decode_body(wire::RLEASE_ACK, &trailing).is_err(),
        "trailing byte after Rlease_ack rejected"
    );
}

// ---------------------------------------------------------------------------
// P0.2 / P0.3: feature-tail negotiation and legacy fallback
// ---------------------------------------------------------------------------

#[test]
fn aead_negotiate_feature_mask_intersection_and_legacy_fallback() {
    // §2.1 version-tail codec bounds: Tversion accepts 0 or 4 tail bytes,
    // Rversion accepts 0, 2 or 6.
    let tv_base = tversion_body(MSIZE, VERSION_AEAD, None);
    for bad_tail in [1usize, 2, 3, 5, 6] {
        let mut raw = tv_base.clone();
        raw.resize(raw.len() + bad_tail, 0);
        assert!(
            msg::decode_body(wire::TVERSION, &raw).is_err(),
            "Tversion rejects a {bad_tail}-byte tail"
        );
    }
    let tv_masked = tversion_body(MSIZE, VERSION_AEAD, Some(0x1234_5678));
    assert_eq!(
        msg::decode_body(wire::TVERSION, &tv_masked).expect("feature-aware Tversion decodes"),
        Msg::Tversion {
            msize: MSIZE,
            version: VERSION_AEAD.to_vec(),
            feature_mask: Some(0x1234_5678),
        }
    );

    let rv_base = rversion_body(MSIZE, VERSION_AEAD, None, None);
    for bad_tail in [1usize, 3, 4, 5, 7] {
        let mut raw = rv_base.clone();
        raw.resize(raw.len() + bad_tail, 0);
        assert!(
            msg::decode_body(wire::RVERSION, &raw).is_err(),
            "Rversion rejects a {bad_tail}-byte tail"
        );
    }
    let rv_epoch = rversion_body(MSIZE, VERSION_AEAD, Some(0x1234), None);
    assert_eq!(
        msg::decode_body(wire::RVERSION, &rv_epoch).expect("epoch-only Rversion decodes"),
        Msg::Rversion {
            msize: MSIZE,
            version: VERSION_AEAD.to_vec(),
            epoch: Some(0x1234),
            feature_mask: None,
        }
    );
    let rv_feature = rversion_body(MSIZE, VERSION_AEAD, Some(0x1234), Some(0x0000_0009));
    assert_eq!(
        msg::decode_body(wire::RVERSION, &rv_feature).expect("feature-aware Rversion decodes"),
        Msg::Rversion {
            msize: MSIZE,
            version: VERSION_AEAD.to_vec(),
            epoch: Some(0x1234),
            feature_mask: Some(0x0000_0009),
        }
    );
    assert!(
        msg::encode_body(
            &Msg::Rversion {
                msize: MSIZE,
                version: VERSION_AEAD.to_vec(),
                epoch: None,
                feature_mask: Some(1),
            },
            &mut Vec::new()
        )
        .is_err(),
        "Rversion feature mask requires the epoch tail"
    );

    let epoch = 0x1234u16;
    let offer = FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_RAS_CALLBACKS | (1u32 << 20);

    // Default P0 server policy advertises zero features but still answers a
    // feature-aware Tversion with the locked epoch+mask tail.
    let mut server = ServerBootstrapDriver::new(epoch, TransportConfig::default());
    let mut factotum = MockFactotum;
    let (mut srv, mut cli, rversion) = feature_exchange(&mut server, &mut factotum, Some(offer));
    let decoded = match msg::decode_body(wire::RVERSION, &rversion[7..]).expect("Rversion decodes")
    {
        Msg::Rversion { msize, version, epoch, feature_mask } => {
            assert_eq!(msize, MSIZE);
            assert_eq!(version, VERSION_AEAD);
            (epoch, feature_mask)
        }
        other => panic!("expected Rversion, got {other:?}"),
    };
    let negotiated = decoded.1.expect("a client tail receives a feature-aware Rversion");
    assert_eq!(decoded.0, Some(epoch));
    assert_eq!(
        rversion_tail(&rversion[7..]),
        &[
            epoch.to_le_bytes()[0],
            epoch.to_le_bytes()[1],
            negotiated.to_le_bytes()[0],
            negotiated.to_le_bytes()[1],
            negotiated.to_le_bytes()[2],
            negotiated.to_le_bytes()[3]
        ],
        "Rversion carries epoch_le[2] followed by feature_mask_le[4]"
    );
    assert_eq!(
        negotiated,
        negotiate(offer, IMPLEMENTED_FEATURES),
        "the reply is the server policy intersection"
    );
    assert_eq!(negotiated, 0, "P0 server advertises no feature");
    assert_eq!(negotiated & !offer, 0, "negotiated mask is a subset of the client offer");
    assert_eq!(negotiated & !FEAT_KNOWN, 0, "unknown bits are never enabled");
    prove_sealed_attach(&mut cli, &mut srv);

    // A configured server policy exercises a non-zero intersection and the
    // dependency closure: unknown bits are stripped and dependents without
    // FEAT_DATAGRAM_WINDOW are cleared.
    let supported = FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH | FEAT_RAS_CALLBACKS;
    let policy = ServerFeaturePolicy { supported };

    let mutlipath_config = TransportConfig::datagram(MSIZE);
    let mut server =
        ServerBootstrapDriver::with_feature_policy(epoch, mutlipath_config, policy);
    let mut factotum = MockFactotum;
    let full_offer = supported | (1u32 << 20) | (1u32 << 31);
    let (mut srv, mut cli, rversion) =
        feature_exchange_config(&mut server, &mut factotum, Some(full_offer), mutlipath_config);
    let mask = match msg::decode_body(wire::RVERSION, &rversion[7..]).expect("Rversion decodes") {
        Msg::Rversion { epoch: Some(e), feature_mask: Some(mask), .. } => {
            assert_eq!(e, epoch);
            mask
        }
        other => panic!("expected feature-aware Rversion, got {other:?}"),
    };
    assert_eq!(mask, negotiate(full_offer, supported));
    assert_eq!(mask, supported);
    assert_eq!(mask & !full_offer, 0);
    assert_eq!(mask & !FEAT_KNOWN, 0);
    prove_sealed_attach(&mut cli, &mut srv);

    let mut server =
        ServerBootstrapDriver::with_feature_policy(epoch, TransportConfig::default(), policy);
    let mut factotum = MockFactotum;
    let closed_offer = FEAT_SACK_NACK | FEAT_MULTIPATH | FEAT_RAS_CALLBACKS | (1u32 << 21);
    let (mut srv, mut cli, rversion) =
        feature_exchange(&mut server, &mut factotum, Some(closed_offer));
    let mask = match msg::decode_body(wire::RVERSION, &rversion[7..]).expect("Rversion decodes") {
        Msg::Rversion { feature_mask: Some(mask), .. } => mask,
        other => panic!("expected feature-aware Rversion, got {other:?}"),
    };
    assert_eq!(mask, negotiate(closed_offer, supported));
    assert_eq!(mask, FEAT_RAS_CALLBACKS, "dependents without FEAT_DATAGRAM_WINDOW are cleared");
    assert_eq!(mask & !closed_offer, 0);
    assert_eq!(mask & !FEAT_KNOWN, 0);
    prove_sealed_attach(&mut cli, &mut srv);

    // A legacy Tversion (no mask tail) receives a legacy-compatible Rversion
    // with no feature-mask tail; the negotiated mask is zero and the sealed
    // transcript still completes.
    let mut server = ServerBootstrapDriver::new(epoch, TransportConfig::default());
    let mut factotum = MockFactotum;
    let (mut srv, mut cli, rversion) = feature_exchange(&mut server, &mut factotum, None);
    let tail = rversion_tail(&rversion[7..]);
    assert!(
        tail.is_empty() || tail.len() == 2,
        "legacy Rversion carries no feature-mask tail, got {} tail bytes",
        tail.len()
    );
    let (reply_epoch, reply_mask) =
        match msg::decode_body(wire::RVERSION, &rversion[7..]).expect("legacy Rversion decodes") {
            Msg::Rversion { epoch, feature_mask, .. } => (epoch, feature_mask),
            other => panic!("expected Rversion, got {other:?}"),
        };
    assert_eq!(reply_mask, None, "legacy fallback has no feature mask");
    if tail.len() == 2 {
        assert_eq!(u16::from_le_bytes([tail[0], tail[1]]), epoch);
        assert_eq!(reply_epoch, Some(epoch));
    } else {
        assert_eq!(reply_epoch, None);
    }
    assert_eq!(FeaturePolicy::legacy().accept(0), Ok(0));
    prove_sealed_attach(&mut cli, &mut srv);
}

// ---------------------------------------------------------------------------
// P0.2 / P0.3: required-feature downgrade refusal and policy validation
// ---------------------------------------------------------------------------

struct ScriptState {
    incoming: VecDeque<u8>,
    written: Vec<Vec<u8>>,
}

struct ScriptIo {
    state: Rc<RefCell<ScriptState>>,
    writer: bool,
}

impl MntIo for ScriptIo {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        if !self.writer {
            return Err("script: reader half cannot write");
        }
        self.state.borrow_mut().written.push(buf.to_vec());
        Ok(buf.len() as u64)
    }
    fn read_some(&mut self, buf: &mut [u8]) -> port::Result<u64> {
        if self.writer {
            return Ok(0);
        }
        let mut state = self.state.borrow_mut();
        let n = buf.len().min(state.incoming.len());
        for dst in buf[..n].iter_mut() {
            *dst = state.incoming.pop_front().expect("queued byte");
        }
        Ok(n as u64)
    }
}

fn script_pair(response: Vec<u8>) -> (Box<dyn MntIo>, Box<dyn MntIo>, Rc<RefCell<ScriptState>>) {
    let state =
        Rc::new(RefCell::new(ScriptState { incoming: response.into(), written: Vec::new() }));
    (
        Box::new(ScriptIo { state: Rc::clone(&state), writer: false }),
        Box::new(ScriptIo { state: Rc::clone(&state), writer: true }),
        state,
    )
}

fn rversion_frame(epoch: Option<u16>, mask: Option<u32>) -> Vec<u8> {
    frame(wire::RVERSION, NOTAG, &rversion_body(MSIZE, VERSION_AEAD, epoch, mask))
}

#[test]
fn aead_negotiate_required_feature_downgrade_is_refused() {
    let policy = FeaturePolicy {
        offer: FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS,
        required: FEAT_RAS_CALLBACKS,
    };
    assert_eq!(policy.validate(), Ok(policy));
    assert_eq!(FeaturePolicy::legacy().validate(), Ok(FeaturePolicy::legacy()));

    assert_eq!(
        FeaturePolicy { offer: FEAT_DATAGRAM_WINDOW, required: FEAT_RAS_CALLBACKS }.validate(),
        Err(FeaturePolicyError::RequiredNotOffered(FEAT_RAS_CALLBACKS))
    );
    let unknown = 1u32 << 20;
    assert_eq!(
        FeaturePolicy { offer: FEAT_DATAGRAM_WINDOW | unknown, required: FEAT_DATAGRAM_WINDOW }
            .validate(),
        Err(FeaturePolicyError::UnknownRequired(unknown))
    );
    assert_eq!(
        FeaturePolicy { offer: FEAT_DATAGRAM_WINDOW, required: unknown }.validate(),
        Err(FeaturePolicyError::UnknownRequired(unknown))
    );
    assert_eq!(
        FeaturePolicy { offer: FEAT_SACK_NACK, required: 0 }.validate(),
        Err(FeaturePolicyError::RequiredNotOffered(FEAT_SACK_NACK))
    );

    // Direct policy acceptance: required missing, unknown stripped, closure
    // strips dependents.
    let accept_policy = FeaturePolicy {
        offer: FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_RAS_CALLBACKS,
        required: FEAT_SACK_NACK,
    };
    assert_eq!(
        accept_policy.accept(FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK),
        Ok(FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK)
    );
    assert_eq!(
        accept_policy.accept(FEAT_DATAGRAM_WINDOW),
        Err(FeaturePolicyError::RequiredMissing(FEAT_SACK_NACK))
    );
    assert_eq!(
        accept_policy.accept(FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | unknown | FEAT_MULTIPATH),
        Ok(FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK),
        "unknown bits and unoffered dependents never enter the negotiated mask"
    );
    assert_eq!(FeaturePolicy::legacy().accept(0), Ok(0));

    // Legacy Rversion (no mask tail => negotiated zero) with a required bit is
    // refused, and the policy offer rides the Tversion feature tail.
    let (r, w, state) = script_pair(rversion_frame(None, None));
    let result = Mnt::negotiate_dialect_with_policy(r, w, MSIZE, Dialect::Aead, policy);
    assert!(result.is_err(), "legacy Rversion silently downgrades a required feature");
    {
        let state = state.borrow();
        assert!(!state.written.is_empty(), "a Tversion was sent");
        assert_eq!(state.written[0][4], wire::TVERSION);
        let Msg::Tversion { msize, version, feature_mask } =
            msg::decode_body(wire::TVERSION, &state.written[0][7..]).expect("Tversion decodes")
        else {
            panic!("expected Tversion");
        };
        assert_eq!(msize, MSIZE);
        assert_eq!(version, VERSION_AEAD);
        assert_eq!(
            feature_mask,
            Some(policy.offer),
            "the mount policy offer is carried on the wire"
        );
    }

    // Epoch-only Rversion also means mask zero and is refused for a required
    // feature.
    let (r, w, _) = script_pair(rversion_frame(Some(0x1234), None));
    let result = Mnt::negotiate_dialect_with_policy(r, w, MSIZE, Dialect::Aead, policy);
    assert!(result.is_err(), "epoch-only Rversion negotiates feature mask zero");

    // A feature-aware reply missing the required bit is refused.
    let (r, w, _) = script_pair(rversion_frame(Some(0x1234), Some(FEAT_DATAGRAM_WINDOW)));
    let result = Mnt::negotiate_dialect_with_policy(r, w, MSIZE, Dialect::Aead, policy);
    assert!(result.is_err(), "feature-aware reply without the required bit is refused");

    // A reply containing the required bit (plus an unknown bit) succeeds.
    let reply =
        rversion_frame(Some(0x1234), Some(FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS | unknown));
    let (r, w, state) = script_pair(reply.clone());
    let negotiated = Mnt::negotiate_dialect_with_policy(r, w, MSIZE, Dialect::Aead, policy)
        .expect("required feature present accepts the session");
    let Negotiated::Aead(handoff) = negotiated else {
        panic!("Dialect::Aead with a feature-aware Rversion must hand off to the engine");
    };
    assert_eq!(handoff.rversion, reply, "the handoff preserves the exact Rversion bytes");
    assert_eq!(handoff.msize, MSIZE);
    let state = state.borrow();
    let Msg::Tversion { feature_mask, .. } =
        msg::decode_body(wire::TVERSION, &state.written[0][7..]).expect("Tversion decodes")
    else {
        panic!("expected Tversion");
    };
    assert_eq!(feature_mask, Some(policy.offer));

    // Legacy policy with no required features still accepts a legacy Rversion.
    let (r, w, _) = script_pair(rversion_frame(None, None));
    let negotiated =
        Mnt::negotiate_dialect_with_policy(r, w, MSIZE, Dialect::Aead, FeaturePolicy::legacy())
            .expect("legacy policy accepts a legacy Rversion");
    assert!(matches!(negotiated, Negotiated::Aead(_)));
}

// ---------------------------------------------------------------------------
// P0.4: detailed ingress rejection outcomes
// ---------------------------------------------------------------------------

fn paired_sessions(config: TransportConfig) -> (Session, Session) {
    let secret = Key::from_bytes(SECRET);
    let mut client = Handshake::new(Role::Client, config);
    let mut server = Handshake::new(Role::Server, config);
    for frame in common::aead_link::handshake_frames() {
        client.absorb_plain(&frame);
        server.absorb_plain(&frame);
    }
    (client.finish(secret.clone()), server.finish(secret))
}

fn seal_bulk_write(client: &mut Session, tag: u16) -> Vec<u8> {
    let message = Msg::Twrite { fid: 7, offset: 0, data: b"bulk payload".to_vec() };
    client
        .seal_lane(
            MeshLane::BulkPage,
            wire::TWRITE,
            tag,
            [0x11; 8],
            &Exts::default(),
            &body(&message),
            0,
        )
        .expect("the client seals a BulkPage Twrite")
}

fn seal_metadata_stat(client: &mut Session, tag: u16) -> Vec<u8> {
    let message = Msg::Tstat { fid: 1 };
    client
        .seal_lane(
            MeshLane::Metadata,
            wire::TSTAT,
            tag,
            [0x22; 8],
            &Exts::default(),
            &body(&message),
            0,
        )
        .expect("the client seals a Metadata Tstat")
}

fn corrupt_payload_keep_header_mac(packet: &mut [u8]) {
    let ct_start = port::chan::HEADER_LEN + port::chan::HEADER_MAC_LEN;
    assert!(
        packet.len() > ct_start + port::chan::PAYLOAD_MAC_LEN,
        "the packet carries ciphertext before its Payload MAC"
    );
    packet[ct_start] ^= 0x80;
}

#[test]
fn aead_transport_ingress_reports_stage_generation_lane_and_seq() {
    let (mut client, mut server) = paired_sessions(TransportConfig::default());
    let mut packet = seal_bulk_write(&mut client, 7);
    let prefix = packet[..port::chan::HEADER_LEN + port::chan::HEADER_MAC_LEN].to_vec();
    corrupt_payload_keep_header_mac(&mut packet);
    assert_eq!(
        &packet[..prefix.len()],
        &prefix[..],
        "only ciphertext changed; header and Header MAC stay valid"
    );
    let reject = match server.open_lane_detailed(
        MeshLane::BulkPage,
        Unverified::new(&mut packet, MSIZE).expect("the packet is bounded"),
        0,
        true,
    ) {
        Ok(_) => panic!("a Stage-2 payload MAC failure must reject"),
        Err(reject) => reject,
    };
    let expected = IngressReject::new(IngressStage::PayloadMac, 0, MeshLane::BulkPage)
        .with_sequence(0)
        .payload_mac();
    assert_eq!(reject, expected);
    assert_eq!(reject.stage, IngressStage::PayloadMac);
    assert_eq!(reject.generation, 0);
    assert_eq!(reject.lane, MeshLane::BulkPage);
    assert_eq!(reject.sequence, Some(0));
    assert!(reject.payload_mac_failed);
    assert!(!reject.duplicate);

    // receive_lane_detailed exposes the same structured outcome on the raw
    // packet path.
    let (mut client2, mut server2) = paired_sessions(TransportConfig::default());
    let mut packet2 = seal_bulk_write(&mut client2, 8);
    corrupt_payload_keep_header_mac(&mut packet2);
    let reject2 = match server2.receive_lane_detailed(&mut packet2, 0, MeshLane::BulkPage) {
        Ok(_) => panic!("a Stage-2 payload MAC failure must reject"),
        Err(reject) => reject,
    };
    assert_eq!(reject2, expected);

    // The historic fail-closed API still tears down the session and zeroizes
    // both key directions.
    let (mut client3, mut server3) = paired_sessions(TransportConfig::default());
    let mut packet3 = seal_bulk_write(&mut client3, 9);
    corrupt_payload_keep_header_mac(&mut packet3);
    let failed = server3.open_lane(
        MeshLane::BulkPage,
        Unverified::new(&mut packet3, MSIZE).expect("the packet is bounded"),
        0,
        true,
    );
    assert!(matches!(failed, Err(Closed)), "open_lane stays fail-closed");
    assert!(server3.is_closed(), "the fail-closed ingress closes the session");
    assert!(server3.keys_zeroized(), "the fail-closed ingress zeroizes keys");

    // Datagram mode: a replayed Metadata datagram reports Replay + duplicate
    // and the lossy detailed path drops it without closing the session.
    let datagram = TransportConfig { datagram_mesh: true, ..TransportConfig::default() };
    let (mut client4, mut server4) = paired_sessions(datagram);
    let packet4 = seal_metadata_stat(&mut client4, 11);
    let mut first = packet4.clone();
    let opened = server4.open_lane_lossy_detailed(
        MeshLane::Metadata,
        Unverified::new(&mut first, MSIZE).expect("the datagram is bounded"),
        0,
        true,
    );
    assert!(opened.is_ok(), "the first datagram is accepted");
    let mut replay = packet4;
    let reject = match server4.open_lane_lossy_detailed(
        MeshLane::Metadata,
        Unverified::new(&mut replay, MSIZE).expect("the datagram is bounded"),
        0,
        true,
    ) {
        Ok(_) => panic!("a replayed datagram must reject"),
        Err(reject) => reject,
    };
    let expected_replay = IngressReject::new(IngressStage::Replay, 0, MeshLane::Metadata)
        .with_sequence(0)
        .duplicate();
    assert_eq!(reject, expected_replay);
    assert_eq!(reject.stage, IngressStage::Replay);
    assert_eq!(reject.generation, 0);
    assert_eq!(reject.lane, MeshLane::Metadata);
    assert_eq!(reject.sequence, Some(0));
    assert!(reject.duplicate);
    assert!(!reject.payload_mac_failed);
    assert!(!server4.is_closed(), "a lossy replay never closes the session");
    assert!(!server4.keys_zeroized(), "a lossy replay keeps its keys");
}

// ---------------------------------------------------------------------------
// P0.6 / P0.7: asynchronous idle callback pump and callback correlation
// ---------------------------------------------------------------------------

struct CallbackReader {
    incoming: Arc<Mutex<VecDeque<u8>>>,
}

impl MntIo for CallbackReader {
    fn write_msg(&mut self, _buf: &[u8]) -> port::Result<u64> {
        Err("test callback reader: writes belong to the other half")
    }
    fn read_some(&mut self, buf: &mut [u8]) -> port::Result<u64> {
        let mut queue = self.incoming.lock().expect("callback queue lock");
        let n = buf.len().min(queue.len());
        for dst in buf[..n].iter_mut() {
            *dst = queue.pop_front().expect("queued byte");
        }
        Ok(n as u64)
    }
    fn poll_idle(&mut self) -> port::Result<bool> {
        Ok(!self.incoming.lock().expect("callback queue lock").is_empty())
    }
}

struct RecordingWriter {
    sent: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl MntIo for RecordingWriter {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        self.sent.lock().expect("writer log lock").push(buf.to_vec());
        Ok(buf.len() as u64)
    }
    fn read_some(&mut self, _buf: &mut [u8]) -> port::Result<u64> {
        Ok(0)
    }
    fn poll_idle(&mut self) -> port::Result<bool> {
        Ok(false)
    }
}

#[test]
fn aead_control_callback_pump_services_idle_client_in_order() {
    let incoming = Arc::new(Mutex::new(VecDeque::new()));
    {
        let mut queue = incoming.lock().expect("callback queue lock");
        let rversion = frame(
            wire::RVERSION,
            NOTAG,
            &body(&Msg::Rversion {
                msize: MSIZE,
                version: b"9P2000".to_vec(),
                epoch: None,
                feature_mask: None,
            }),
        );
        queue.extend(rversion);

        let first = Msg::TleaseRevoke {
            qid_path: 0x1000,
            lease_gen: 2,
            target_mode: 2,
            num_blocks: 1,
            block_ranges: [3u32.to_le_bytes(), 5u32.to_le_bytes()].concat(),
        };
        let second = Msg::TleaseRevoke {
            qid_path: 0x2000,
            lease_gen: 4,
            target_mode: 1,
            num_blocks: 1,
            block_ranges: [7u32.to_le_bytes(), 9u32.to_le_bytes()].concat(),
        };
        queue.extend(frame(wire::TLEASE_REVOKE, 0x8123, &body(&first)));
        queue.extend(frame(wire::TLEASE_REVOKE, 0x8124, &body(&second)));
    }
    let sent = Arc::new(Mutex::new(Vec::new()));
    let mnt = Arc::new(
        Mnt::negotiate(
            Box::new(CallbackReader { incoming: Arc::clone(&incoming) }),
            Box::new(RecordingWriter { sent: Arc::clone(&sent) }),
            MSIZE,
        )
        .expect("the local session negotiates"),
    );
    assert_eq!(mnt.callback_len(), 0, "queued wire callbacks are not yet routed");
    assert!(devmnt::register_idle_mnt(&mnt), "the idle callback pump accepts a fresh session");
    assert!(
        !devmnt::register_idle_mnt(&mnt),
        "a duplicate idle registration reports already registered"
    );

    // No RPC is issued and service_callbacks is never called manually: the
    // periodic session poll itself must pull and acknowledge both callbacks.
    let _ = devmnt::poll_sessions(1_000);
    let acks: Vec<Vec<u8>> = {
        let frames = sent.lock().expect("writer log lock");
        frames.iter().filter(|frame| frame.get(4) == Some(&wire::RLEASE_ACK)).cloned().collect()
    };
    assert_eq!(acks.len(), 2, "both idle control callbacks are served and acked");
    assert_eq!(mnt.callback_len(), 0, "the pump drained the callback queue");
    let tag1 = u16::from_le_bytes([acks[0][5], acks[0][6]]);
    let tag2 = u16::from_le_bytes([acks[1][5], acks[1][6]]);
    assert_eq!((tag1, tag2), (0x8123, 0x8124), "acks preserve callback arrival order");
    assert_eq!(acks[0].len(), 7 + 17, "Rlease_ack carries the exact 17-byte body");
    let ack1 = msg::decode_body(wire::RLEASE_ACK, &acks[0][7..]).expect("first ack decodes");
    let ack2 = msg::decode_body(wire::RLEASE_ACK, &acks[1][7..]).expect("second ack decodes");
    assert_eq!(ack1, Msg::RleaseAck { qid_path: 0x1000, lease_gen: 2, client_status: 0 });
    assert_eq!(ack2, Msg::RleaseAck { qid_path: 0x2000, lease_gen: 4, client_status: 0 });

    let _ = devmnt::poll_sessions(1_001);
    let total_acks = {
        let frames = sent.lock().expect("writer log lock");
        frames.iter().filter(|frame| frame.get(4) == Some(&wire::RLEASE_ACK)).count()
    };
    assert_eq!(total_acks, 2, "an idle tick does not duplicate acknowledgements");

    // Callback correlation: wrong tag, QID, generation and kind are refused
    // and leave the pending entry intact; a retired tag cannot be replayed.
    let mut pending = PendingCallbacks::new(4);
    let lease_tag = pending
        .alloc(CallbackKind::LeaseRevoke, Some(0x1000), Some(2))
        .expect("lease callback tag");
    assert!((0x8000..=0xFFFE).contains(&lease_tag));
    assert_eq!(pending.take_lease_ack(lease_tag, 0x2000, 2), Err(CallbackError::IdentityMismatch));
    assert_eq!(pending.take_lease_ack(lease_tag, 0x1000, 3), Err(CallbackError::IdentityMismatch));
    assert_eq!(pending.take_lease_ack(0x9000, 0x1000, 2), Err(CallbackError::UnknownTag));
    let ras_tag = pending.alloc(CallbackKind::RasEvent, None, None).expect("RAS callback tag");
    assert_eq!(pending.take_lease_ack(ras_tag, 0, 0), Err(CallbackError::KindMismatch));
    assert_eq!(pending.take_ras_ack(lease_tag), Err(CallbackError::KindMismatch));
    assert_eq!(pending.len(), 2, "rejected acknowledgements do not retire tags");
    assert_eq!(pending.take_lease_ack(lease_tag, 0x1000, 2).map(|entry| entry.tag), Ok(lease_tag));
    assert_eq!(
        pending.take_lease_ack(lease_tag, 0x1000, 2),
        Err(CallbackError::UnknownTag),
        "a retired lease callback tag is not accepted twice"
    );
    assert_eq!(pending.take_ras_ack(ras_tag).map(|entry| entry.kind), Ok(CallbackKind::RasEvent));
    assert!(pending.is_empty());
}

// ---------------------------------------------------------------------------
// P0.3 / P0.8: short feature-mask and monotonic-timer pins
// ---------------------------------------------------------------------------

#[test]
fn feature_mask_closure_and_sentinels() {
    assert_eq!(FEAT_DATAGRAM_WINDOW, 1 << 0);
    assert_eq!(FEAT_SACK_NACK, 1 << 1);
    assert_eq!(FEAT_MULTIPATH, 1 << 2);
    assert_eq!(FEAT_RAS_CALLBACKS, 1 << 3);
    assert_eq!(FEAT_PAGE_MANIFEST, 1 << 4);
    assert_eq!(FEAT_BURST_FENCED_WRITES, 1 << 5);
    assert_eq!(FEAT_OPERATION_ID, 1 << 6);
    assert_eq!(
        FEAT_KNOWN,
        FEAT_DATAGRAM_WINDOW
            | FEAT_SACK_NACK
            | FEAT_MULTIPATH
            | FEAT_RAS_CALLBACKS
            | FEAT_PAGE_MANIFEST
            | FEAT_BURST_FENCED_WRITES
            | FEAT_OPERATION_ID
    );
    assert_eq!(IMPLEMENTED_FEATURES, 0, "P0 advertises no feature");

    assert!(!prerequisites_satisfied(FEAT_SACK_NACK));
    assert!(!prerequisites_satisfied(FEAT_MULTIPATH));
    assert!(!prerequisites_satisfied(FEAT_DATAGRAM_WINDOW | FEAT_MULTIPATH));
    assert!(prerequisites_satisfied(FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK));
    assert!(prerequisites_satisfied(FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH));
    assert!(prerequisites_satisfied(
        FEAT_RAS_CALLBACKS | FEAT_PAGE_MANIFEST | FEAT_BURST_FENCED_WRITES
    ));

    assert_eq!(dependency_closure(FEAT_SACK_NACK), 0);
    assert_eq!(dependency_closure(FEAT_MULTIPATH), 0);
    assert_eq!(dependency_closure(FEAT_MULTIPATH | FEAT_SACK_NACK), 0);
    assert_eq!(dependency_closure(FEAT_MULTIPATH | FEAT_DATAGRAM_WINDOW), FEAT_DATAGRAM_WINDOW);
    assert_eq!(dependency_closure(FEAT_RAS_CALLBACKS | 0xFFFF_0000), FEAT_RAS_CALLBACKS);
    assert_eq!(dependency_closure(0xFFFF_FFFF), FEAT_KNOWN);
    assert_eq!(dependency_closure(FEAT_KNOWN), FEAT_KNOWN);
    assert_eq!(dependency_closure(dependency_closure(0xFFFF_FFFF)), FEAT_KNOWN);

    assert_eq!(
        negotiate(0xFFFF_FFFF, 0xFFFF_FFFF),
        FEAT_KNOWN,
        "unknown bits are ignored even when both peers offer them"
    );
    assert_eq!(
        negotiate(FEAT_SACK_NACK, FEAT_SACK_NACK),
        0,
        "the dependency closure runs after the intersection"
    );
    assert_eq!(
        negotiate(
            FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH | FEAT_RAS_CALLBACKS,
            FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS,
        ),
        FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS
    );
    let all = FEAT_DATAGRAM_WINDOW
        | FEAT_SACK_NACK
        | FEAT_MULTIPATH
        | FEAT_RAS_CALLBACKS
        | FEAT_PAGE_MANIFEST
        | FEAT_BURST_FENCED_WRITES;
    assert_eq!(negotiate(all, all), all);
}

#[test]
fn monotonic_timer_and_deadlines_are_saturating() {
    use port::clock::{MonotonicTimer, deadline_after, expired};

    assert_eq!(deadline_after(10, 5), 15);
    assert_eq!(deadline_after(u64::MAX - 2, 10), u64::MAX);
    assert!(expired(15, 15));
    assert!(expired(16, 15));
    assert!(!expired(14, 15));
    assert!(expired(u64::MAX, u64::MAX));

    let mut timer = MonotonicTimer::start(100);
    assert_eq!(timer.elapsed(100), 0);
    assert_eq!(timer.elapsed(99), 0, "elapsed never underflows before the anchor");
    assert_eq!(timer.elapsed(125), 25);
    assert!(!timer.elapsed_at_least(124, 25));
    assert!(timer.elapsed_at_least(125, 25));
    timer.reset(200);
    assert_eq!(timer.elapsed(250), 50);
}

// ---------------------------------------------------------------------------
// P0.9: port-side unknown-advisory sanity (the r9term-proto pin lives with
// the userland owner; port cannot depend on r9term-proto).
// ---------------------------------------------------------------------------

#[test]
fn aead_unknown_advisory_records_skip_cleanly_port_sanity() {
    let advisory_bit = 1u16 << 15;
    let advisory_record = [15u8, 0, 3, 0, 0xaa, 0xbb, 0xcc, 0];
    let exts =
        tlv::parse(advisory_bit, &advisory_record).expect("an unknown advisory record is skipped");
    assert_eq!(exts.skipped_advisory_mask, advisory_bit);
    assert_eq!(exts.mask(), 0, "a skipped advisory record sets no known field");

    let mut area = Vec::new();
    tlv::encode(&Exts { deadline: Some(0x0102_0304_0506_0708), ..Exts::default() }, &mut area);
    area.extend_from_slice(&advisory_record);
    let exts = tlv::parse(port::chan::EXT_DEADLINE | advisory_bit, &area)
        .expect("known extensions and an unknown advisory record coexist");
    assert_eq!(exts.deadline, Some(0x0102_0304_0506_0708));
    assert_eq!(exts.skipped_advisory_mask, advisory_bit);

    assert!(
        tlv::parse(advisory_bit, &advisory_record[..7]).is_err(),
        "a truncated advisory record still fails framing validation"
    );
    let mut bad_padding = advisory_record;
    bad_padding[7] = 1;
    assert!(tlv::parse(advisory_bit, &bad_padding).is_err(), "nonzero advisory padding fails");
    assert!(
        tlv::parse(1 << 7, &[7u8, 0, 0, 0, 0, 0, 0, 0]).is_err(),
        "unknown mandatory bit 7 still fails closed"
    );
}
